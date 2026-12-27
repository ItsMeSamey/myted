//! Compact, backward-compatible history payload codec.
use base64::prelude::*;
use flate2::{Compression, read::ZlibEncoder};
use std::io::Read;

// The persisted history schema remains length-prefixed zlib/base64. For at
// most four UTF-8 bytes with no possible DEFLATE length/distance match, a
// final fixed-literal block is sufficient; dynamic compression cannot save
// payload bits here. No compressor allocation for normal one-key revisions.
const TINY_ENCODED_MAX: usize = 16;
fn tiny_payload(bytes: &[u8]) -> Option<([u8; TINY_ENCODED_MAX], usize)> {
    if bytes.is_empty()
        || bytes.len() > 4
        || (bytes.len() == 4 && bytes.iter().all(|&b| b == bytes[0]))
    {
        return None;
    }
    let mut out = [0u8; TINY_ENCODED_MAX];
    out[..4].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
    // Valid zlib CMF/FLG, 32 KiB window, fastest/no dictionary.
    out[4..6].copy_from_slice(&[0x78, 0x01]);
    let mut bits = 3u64; // BFINAL=1; BTYPE=01; little-endian bit packing.
    let mut used = 3u32;
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        let (code, width) = if byte < 144 {
            (0x30 + u32::from(byte), 8)
        } else {
            (0x190 + u32::from(byte) - 144, 9)
        };
        bits |= u64::from(code.reverse_bits() >> (32 - width)) << used;
        used += width;
        // Adler-32: four bytes cannot approach the modulus.
        a += u32::from(byte);
        b += a;
    }
    used += 7; // fixed Huffman end-of-block symbol 256 is seven zero bits.
    let deflated = used.div_ceil(8) as usize;
    out[6..6 + deflated].copy_from_slice(&bits.to_le_bytes()[..deflated]);
    let end = 6 + deflated;
    out[end..end + 4].copy_from_slice(&((b << 16) | a).to_be_bytes());
    Some((out, end + 4))
}
fn pack_tiny(text: &[u16]) -> Option<String> {
    if text.len() > 4 {
        return None;
    }
    if text.is_empty() {
        return Some(BASE64_STANDARD.encode([0u8; 4]));
    }
    let mut bytes = [0u8; 4];
    let mut len = 0usize;
    for c in char::decode_utf16(text.iter().copied()) {
        let mut scratch = [0u8; 4];
        let value = c
            .unwrap_or(char::REPLACEMENT_CHARACTER)
            .encode_utf8(&mut scratch)
            .as_bytes();
        let end = len + value.len();
        if end > bytes.len() {
            return None;
        }
        bytes[len..end].copy_from_slice(value);
        len = end;
    }
    let (data, end) = tiny_payload(&bytes[..len])?;
    Some(BASE64_STANDARD.encode(&data[..end]))
}
pub(crate) fn pack(text: &[u16]) -> String {
    pack_tiny(text).unwrap_or_else(|| pack_flate(text))
}
pub(crate) fn pack_flate(text: &[u16]) -> String {
    let bytes = String::from_utf16_lossy(text).into_bytes();
    let mut data = (bytes.len() as u32).to_be_bytes().to_vec();
    if !bytes.is_empty() {
        ZlibEncoder::new(&bytes[..], Compression::fast())
            .read_to_end(&mut data)
            .unwrap();
    }
    BASE64_STANDARD.encode(data)
}
// Recognize only the exact canonical tiny stream. Re-encoding its bounded
// literals proves the complete header, EOB, padding, checksum, and length
// before returning; all other streams are delegated to the existing strict
// inflater, including valid historical encodings of tiny edits.
fn unpack_tiny(data: &[u8]) -> Option<Vec<u16>> {
    let len = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
    if len == 0 {
        return (data.len() == 4).then(Vec::new);
    }
    if !(1..=4).contains(&len) || data.len() > TINY_ENCODED_MAX || data.get(4..6)? != [0x78, 0x01] {
        return None;
    }
    let end = data.len().checked_sub(4)?;
    let deflated = data.get(6..end)?;
    let mut padded = [0u8; 8];
    padded[..deflated.len()].copy_from_slice(deflated);
    let mut bits = u64::from_le_bytes(padded);
    if bits & 7 != 3 {
        return None;
    }
    bits >>= 3;
    let mut bytes = [0u8; 4];
    for byte in &mut bytes[..len] {
        let code8 = (bits as u8).reverse_bits();
        if (0x30..=0xbf).contains(&code8) {
            *byte = code8 - 0x30;
            bits >>= 8;
        } else {
            let code9 = ((bits as u16).reverse_bits() >> 7) & 0x1ff;
            if !(0x190..=0x1ff).contains(&code9) {
                return None;
            }
            *byte = (code9 - 0x190 + 144) as u8;
            bits >>= 9;
        }
    }
    let (canonical, n) = tiny_payload(&bytes[..len])?;
    if data != &canonical[..n] {
        return None;
    }
    Some(
        std::str::from_utf8(&bytes[..len])
            .ok()?
            .encode_utf16()
            .collect(),
    )
}
// The first six decoded bytes contain the declared UTF-8 payload length.
// Inspect it without inflating or allocating the full encoded history node.
pub(crate) fn decoded_utf8_len(encoded: &str) -> Option<usize> {
    let mut header = [0u8; 6];
    let n = BASE64_STANDARD.decode_slice(encoded.as_bytes().get(..8)?, &mut header).ok()?;
    if n < 4 { return None; }
    Some(u32::from_be_bytes(header[..4].try_into().ok()?) as usize)
}

pub(crate) fn unpack(encoded: &str) -> Option<Vec<u16>> {
    // Base64 of at most 16 raw bytes fits 24 ASCII bytes. Decode into stack
    // scratch first; no temporary heap input/output or inflater on tiny edits.
    if encoded.len() <= 24 {
        let mut data = [0u8; 24];
        if let Ok(n) = BASE64_STANDARD.decode_slice(encoded, &mut data) {
            if let Some(text) = unpack_tiny(&data[..n]) {
                return Some(text);
            }
            return unpack_flate(&data[..n]);
        }
    }
    let data = BASE64_STANDARD.decode(encoded).ok()?;
    unpack_flate(&data)
}
pub(crate) fn unpack_flate(data: &[u8]) -> Option<Vec<u16>> {
    let len = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
    if len == 0 && data.len() == 4 {
        return Some(vec![]);
    }
    if len > 512 * 1024 * 1024 {
        return None;
    }
    let mut decoder = flate2::Decompress::new(true);
    let mut bytes = Vec::new();
    let mut chunk = [0; 16384];
    loop {
        let start = decoder.total_in() as usize;
        let prev = decoder.total_out() as usize;
        let status = decoder
            .decompress(
                &data[4 + start..],
                &mut chunk,
                flate2::FlushDecompress::None,
            )
            .ok()?;
        let count = decoder.total_out() as usize - prev;
        if prev + count > len {
            return None;
        }
        bytes.extend_from_slice(&chunk[..count]);
        if status == flate2::Status::StreamEnd {
            break;
        }
        if count == 0 && decoder.total_in() as usize == start {
            return None;
        }
    }
    if bytes.len() != len || decoder.total_in() as usize + 4 != data.len() {
        return None;
    }
    Some(std::str::from_utf8(&bytes).ok()?.encode_utf16().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn oracle(text: &[u16]) {
        let old = pack_flate(text);
        let new = pack(text);
        let expected: Vec<_> = String::from_utf16_lossy(text).encode_utf16().collect();
        assert_eq!(decoded_utf8_len(&old), Some(String::from_utf16_lossy(text).len()));
        assert_eq!(decoded_utf8_len(&new), Some(String::from_utf16_lossy(text).len()));
        assert_eq!(unpack(&old), Some(expected.clone()), "old-to-new {text:?}");
        assert_eq!(unpack(&new), Some(expected.clone()), "new-to-new {text:?}");
        assert_eq!(
            unpack_flate(&BASE64_STANDARD.decode(&new).unwrap()),
            Some(expected),
            "new-to-old {text:?}"
        );
        assert!(
            new.len() <= old.len(),
            "history payload disk growth {text:?}: {} > {}",
            new.len(),
            old.len()
        );
        if let Some(tiny) = pack_tiny(text) {
            assert_eq!(tiny, new);
            assert_eq!(
                unpack_tiny(&BASE64_STANDARD.decode(&tiny).unwrap()),
                unpack(&old)
            );
        }
    }
    #[test]
    fn tiny_cross_codec_no_growth() {
        oracle(&[]);
        for unit in 0..=127 {
            oracle(&[unit]);
        }
        for code in [
            0x80, 0x7ff, 0x800, 0xd7ff, 0xe000, 0xffff, 0x10000, 0x10ffff, 0x1f600, 0x1f9ca,
        ] {
            let mut units = [0u16; 2];
            oracle(char::from_u32(code).unwrap().encode_utf16(&mut units));
        }
        for text in [
            [0xd800, 0],
            [0xdc00, 0],
            [0xd800, 0xd800],
            [0xdc00, 0xdc00],
            [0xd800, 0xdc00],
        ] {
            oracle(&text);
        }
        for case in [
            "aaaa",
            "\n\n\n\n",
            "abab",
            "abcd",
            "aaa",
            "éa",
            "aé",
            "ââ",
            "日a",
            "日",
            "😀",
            "😀a",
            "long repetitive repetitive",
        ] {
            oracle(&case.encode_utf16().collect::<Vec<_>>());
        }
        let mut seed = 74239u32;
        for i in 0..256 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let chars = [
                (seed & 0x7f) as u16,
                ((seed >> 7) & 0x7f) as u16,
                ((seed >> 14) & 0x7f) as u16,
                ((seed >> 21) & 0x7f) as u16,
            ];
            oracle(&chars[..i % 4 + 1]);
            if let Some(c) = char::from_u32(seed % 0x110000) {
                let mut pair = [0u16; 2];
                oracle(c.encode_utf16(&mut pair));
            }
        }
    }
    #[test]
    fn tiny_corruption_falls_back_to_strict_decoder() {
        for sample in ["x", "abc", "é", "日", "😀"] {
            let original = BASE64_STANDARD
                .decode(pack(&sample.encode_utf16().collect::<Vec<_>>()))
                .unwrap();
            for i in 0..original.len() {
                for bit in 0..8 {
                    let mut changed = original.clone();
                    changed[i] ^= 1 << bit;
                    assert_eq!(
                        unpack(&BASE64_STANDARD.encode(&changed)),
                        unpack_flate(&changed),
                        "mutated byte {i} bit {bit}"
                    );
                }
                let prefix = &original[..i];
                assert_eq!(
                    unpack(&BASE64_STANDARD.encode(prefix)),
                    unpack_flate(prefix)
                );
            }
            let mut extra = original.clone();
            extra.push(0);
            assert_eq!(
                unpack(&BASE64_STANDARD.encode(&extra)),
                unpack_flate(&extra)
            );
            assert!(unpack(&BASE64_STANDARD.encode(&extra)).is_none());
        }
        assert!(unpack("not base64!!").is_none());
    }
}
