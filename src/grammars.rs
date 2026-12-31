use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};
const PACKAGES: &[(&str, &str, &str, &str)] = &[
    (
        "syntect",
        "syntect",
        "5.3.0",
        "656b45c05d95a5704399aeef6bd0ddec7b2b3531b7c9e900abbf7c4d2190c925",
    ),
    (
        "bash",
        "tree-sitter-bash",
        "0.25.1",
        "9e5ec769279cc91b561d3df0d8a5deb26b0ad40d183127f409494d6d8fc53062",
    ),
    (
        "c",
        "tree-sitter-c",
        "0.24.2",
        "a9b2eb57a55fed6b00812912e730b7a275cf4fe98bfd6a5d76263d4438371728",
    ),
    (
        "cpp",
        "tree-sitter-cpp",
        "0.23.4",
        "df2196ea9d47b4ab4a31b9297eaa5a5d19a0b121dceb9f118f6790ad0ab94743",
    ),
    (
        "css",
        "tree-sitter-css",
        "0.25.0",
        "a5cbc5e18f29a2c6d6435891f42569525cf95435a3e01c2f1947abcde178686f",
    ),
    (
        "go",
        "tree-sitter-go",
        "0.25.0",
        "c8560a4d2f835cc0d4d2c2e03cbd0dde2f6114b43bc491164238d333e28b16ea",
    ),
    (
        "html",
        "tree-sitter-html",
        "0.23.2",
        "261b708e5d92061ede329babaaa427b819329a9d427a1d710abb0f67bbef63ee",
    ),
    (
        "java",
        "tree-sitter-java",
        "0.23.5",
        "0aa6cbcdc8c679b214e616fd3300da67da0e492e066df01bcf5a5921a71e90d6",
    ),
    (
        "javascript",
        "tree-sitter-javascript",
        "0.25.0",
        "68204f2abc0627a90bdf06e605f5c470aa26fdcb2081ea553a04bdad756693f5",
    ),
    (
        "json",
        "tree-sitter-json",
        "0.24.8",
        "4d727acca406c0020cffc6cf35516764f36c8e3dc4408e5ebe2cb35a947ec471",
    ),
    (
        "kotlin",
        "tree-sitter-kotlin-ng",
        "1.1.0",
        "e800ebbda938acfbf224f4d2c34947a31994b1295ee6e819b65226c7b51b4450",
    ),
    (
        "lua",
        "tree-sitter-lua",
        "0.5.0",
        "8daaf5f4235188a58603c39760d5fa5d4b920d36a299c934adddae757f32a10c",
    ),
    (
        "python",
        "tree-sitter-python",
        "0.25.0",
        "6bf85fd39652e740bf60f46f4cda9492c3a9ad75880575bf14960f775cb74a1c",
    ),
    (
        "rust",
        "tree-sitter-rust",
        "0.24.2",
        "439e577dbe07423ec2582ac62c7531120dbfccfa6e5f92406f93dd271a120e45",
    ),
    (
        "toml",
        "tree-sitter-toml-ng",
        "0.7.0",
        "e9adc2c898ae49730e857d75be403da3f92bb81d8e37a2f918a08dd10de5ebb1",
    ),
    (
        "typescript",
        "tree-sitter-typescript",
        "0.23.2",
        "6c5f76ed8d947a75cc446d5fccd8b602ebf0cde64ccf2ffa434d873d7a575eff",
    ),
    (
        "yaml",
        "tree-sitter-yaml",
        "0.7.2",
        "53c223db85f05e34794f065454843b0668ebc15d240ada63e2b5939f43ce7c97",
    ),
    (
        "zig",
        "tree-sitter-zig",
        "1.1.2",
        "ab11fc124851b0db4dd5e55983bbd9631192e93238389dcd44521715e5d53e28",
    ),
];

fn run(cmd: &mut Command) -> io::Result<()> {
    let status = cmd.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{cmd:?}: {status}")))
    }
}

fn install(key: &str, dest: &Path) -> io::Result<()> {
    let lookup = if key == "tsx" { "typescript" } else { key };
    let &(_, name, version, digest) = PACKAGES.iter().find(|p| p.0 == lookup).unwrap();
    let base = format!("{name}-{version}");
    let work = tempfile::tempdir_in(dest)?;
    let archive = work.path().join("source.crate");
    run(Command::new("curl")
        .args([
            "-fsSL",
            "--proto",
            "=https",
            "--retry",
            "2",
            "--max-time",
            "90",
            "-o",
        ])
        .arg(&archive)
        .arg(format!(
            "https://static.crates.io/crates/{name}/{base}.crate"
        )))?;
    if format!("{:x}", Sha256::digest(fs::read(&archive)?)) != digest {
        return Err(io::Error::other("checksum mismatch"));
    }
    // Extract only the pinned, verified crate into a private temporary directory.
    run(Command::new("tar")
        .args(["-xzf"])
        .arg(&archive)
        .args(["--no-same-owner", "--no-same-permissions", "-C"])
        .arg(work.path()))?;
    let root = work.path().join(base);
    if key == "syntect" {
        fs::rename(
            root.join("assets/default_newlines.packdump"),
            dest.join("syntax.packdump"),
        )?;
    } else {
        let src = if name == "tree-sitter-typescript" {
            root.join(key)
        } else {
            root.clone()
        }
        .join("src");
        let out = work.path().join(format!("{key}.so"));
        let mut cc = Command::new(
            env::var_os("CC")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "cc".into()),
        );
        cc.args(["-std=c11", "-O2", "-shared", "-fPIC", "-I"])
            .arg(&src)
            .arg(src.join("parser.c"));
        if src.join("scanner.c").is_file() {
            cc.arg(src.join("scanner.c"));
        }
        run(cc.arg("-o").arg(&out).env("TMPDIR", work.path()))?;
        let query = root.join("queries/highlights.scm");
        if query.is_file() {
            fs::rename(query, dest.join(format!("{key}.scm")))?;
        }
        fs::rename(out, dest.join(format!("{key}.so")))?;
    }
    println!("Installed {key} {version}");
    Ok(())
}

pub fn desktop_entry(exe: &Path, dest: &Path) -> io::Result<()> {
    let exe = std::path::absolute(exe)?;
    let exe = exe
        .to_str()
        .ok_or_else(|| io::Error::other("non-UTF-8 executable path"))?;
    if exe.contains(['\n', '\r']) {
        return Err(io::Error::other("invalid executable path"));
    }
    let escaped = exe
        .replace('\\', "\\\\\\\\")
        .replace('"', "\\\\\"")
        .replace('$', "\\\\$")
        .replace('`', "\\\\`")
        .replace('%', "%%");
    let entry = include_str!("../packaging/myted.desktop")
        .replace("Exec=myted %F", &format!("Exec=\"{escaped}\" %F"));
    // Leave an unchanged entry alone on repeated local installs. Read at
    // most the expected length plus one, even if the file grows meanwhile.
    use std::io::Read;
    if let Ok((file, meta)) = crate::document::open_regular(dest)
        && meta.len() == entry.len() as u64
    {
        let mut current = Vec::with_capacity(entry.len() + 1);
        if file.take(meta.len() + 1).read_to_end(&mut current).is_ok()
            && current == entry.as_bytes()
        {
            return Ok(());
        }
    }
    fs::write(dest, entry)
}

#[test]
fn desktop_entry_preserves_unchanged_launcher_and_updates_moved_executable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("myted.desktop");
    let exe = dir.path().join("my % editor");
    desktop_entry(&exe, &path).unwrap();
    let file = fs::File::open(&path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH).unwrap();
    desktop_entry(&exe, &path).unwrap();
    assert_eq!(path.metadata().unwrap().modified().unwrap(), std::time::UNIX_EPOCH);
    assert!(fs::read_to_string(&path).unwrap().contains("my %% editor"));
    desktop_entry(&dir.path().join("moved"), &path).unwrap();
    let updated = fs::read_to_string(path).unwrap();
    assert!(updated.contains("Name=MyTed\n") && updated.contains("moved\" %F"));
}

pub fn cli(args: Vec<String>) -> std::process::ExitCode {
    match execute(args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("myted grammars: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn execute(args: Vec<String>) -> io::Result<()> {
    let mut available: Vec<_> = PACKAGES.iter().map(|p| p.0).collect();
    available.push("tsx");
    if args == ["--help"] || args == ["-h"] {
        println!(
            "Usage: myted grammars <language IDs | all>\nAvailable: {}",
            available.join(", ")
        );
        return Ok(());
    }
    let mut keys = Vec::new();
    if args == ["all"] {
        keys = available.clone();
    } else {
        for key in &args {
            if !available.contains(&key.as_str()) {
                return Err(io::Error::other(format!("unknown language: {key}")));
            }
            if !keys.contains(&key.as_str()) {
                keys.push(key);
            }
        }
    }
    let home = env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".local/share")
        });
    if keys.is_empty() || !home.is_absolute() {
        return Err(io::Error::other(
            "Specify valid languages and an absolute data directory",
        ));
    }
    let dest = home.join("myted/grammars");
    fs::create_dir_all(&dest)?;
    for batch in keys.chunks(3) {
        std::thread::scope(|scope| {
            let jobs: Vec<_> = batch
                .iter()
                .map(|key| scope.spawn(|| install(key, &dest)))
                .collect();
            for job in jobs {
                job.join()
                    .map_err(|_| io::Error::other("installer worker failed"))??;
            }
            Ok::<_, io::Error>(())
        })?;
    }
    println!("Restart MyTed to load the new grammars.");
    Ok(())
}
