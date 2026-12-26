import hashlib
import io
from pathlib import Path
import tarfile
import tempfile
import unittest

from stage_ui import MODULE, SUPPORT, stage


class StageTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.lock = self.base / "ui.lock"
        self.cache = self.base / "cache"
        self.rev = "a" * 40
        self.archive = self.base / f"smallthingz-ui-{self.rev}.tar.gz"
        self.prefix = f"ui-{self.rev}/"
        self.make()

    def make(self, extra=None, kind=tarfile.REGTYPE):
        with tarfile.open(self.archive, "w:gz") as out:
            entry = tarfile.TarInfo(self.prefix + str(MODULE / "demo.cpp"))
            entry.size = 2
            out.addfile(entry, io.BytesIO(b"ok"))
            for path in sorted(SUPPORT | {MODULE / "LICENSE"}):
                out.addfile(tarfile.TarInfo(self.prefix + str(path)))
            if extra:
                entry = tarfile.TarInfo(extra)
                entry.type = kind
                entry.linkname = "../../outside"
                out.addfile(entry)
        digest = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        self.lock.write_text(f"_ui_commit={self.rev}\n_ui_sha256={digest}\n")

    def prepare(self):
        return stage(self.lock, None, self.cache)

    def test_offline_and_warm(self):
        root = self.prepare()
        self.assertEqual((root / MODULE / "demo.cpp").read_bytes(), b"ok")

        def stats():
            return {p: (p.stat().st_ino, p.stat().st_mtime_ns)
                    for p in self.cache.rglob("*")}

        before = stats()
        self.assertEqual(root, self.prepare())
        self.assertEqual(before, stats())

    def test_bad_hash_even_warm(self):
        self.prepare()
        self.archive.write_bytes(b"wrong")
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            self.prepare()

    def test_unrelated(self):
        root = self.prepare()
        self.make(self.prefix + "other/file")
        self.assertEqual(root, self.prepare())
        self.assertFalse((root / "other").exists())

    def test_lock(self):
        self.lock.write_text(self.lock.read_text() + "echo unexpected\n")
        with self.assertRaises(ValueError):
            self.prepare()

    def test_paths(self):
        for name in ("/absolute", "ui-other/file", self.prefix + "../outside",
                     self.prefix + str(MODULE / "demo.cpp"), self.prefix + "x" * 161,
                     self.prefix + "x/" * 33 + "file"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.make(name)
                self.prepare()
        self.assertFalse(self.cache.exists())

    def test_links_and_fifo(self):
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.FIFOTYPE):
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                self.make(self.prefix + "link", kind)
                self.prepare()
        self.assertFalse(self.cache.exists())

    def test_cache_links(self):
        self.cache.symlink_to(self.base)
        with self.assertRaises(ValueError):
            self.prepare()
        self.cache.unlink()
        root = self.prepare()
        (root / MODULE).rename(self.base / "outside")
        (root / MODULE).symlink_to(self.base / "outside")
        with self.assertRaises(ValueError):
            self.prepare()

    def test_cache_drift(self):
        (self.prepare() / MODULE / "demo.cpp").write_bytes(b"no")
        with self.assertRaises(ValueError):
            self.prepare()


if __name__ == "__main__":
    unittest.main()
