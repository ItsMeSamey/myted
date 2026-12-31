use std::process::Command;
fn query(key: &str) -> String {
    let out = Command::new("qmake6")
        .args(["-query", key])
        .output()
        .expect("Qt 6 development tools required");
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().into()
}
fn source_path(name: &str, pin_flag: &str, format_path: impl FnOnce(&str) -> String) -> String {
    println!("cargo:rerun-if-env-changed={name}");
    let path = match std::env::var(name) {
        Ok(path) => path,
        Err(std::env::VarError::NotPresent) => {
            let pin = Command::new("python3")
                .args(["-I", "-B", "scripts/stage_ui.py", pin_flag])
                .stderr(std::process::Stdio::inherit())
                .output()
                .expect("Python 3.9+ required to read UI locks");
            assert!(pin.status.success(), "invalid UI lock");
            let fields = String::from_utf8(pin.stdout).unwrap();
            let (first, _) = fields.split_once(' ').unwrap();
            format_path(first)
        }
        Err(e) => panic!("invalid UI source path: {e}"),
    };
    assert!(!path.contains(['\r', '\n']), "invalid UI source path");
    println!("cargo:rerun-if-changed={path}");
    path
}
fn main() {
    for input in [
        "ui.lock",
        "ui.stage.lock",
        "ui.sources.sha256",
        "scripts/stage_ui.py",
        "scripts/stage_ui_bootstrap.py",
    ] {
        println!("cargo:rerun-if-changed={input}");
    }
    println!("cargo:rerun-if-env-changed=SMALLTHINGZ_UI_CACHE");
    let archive = source_path("SMALLTHINGZ_UI_ARCHIVE", "--pin", |commit| {
        format!("smallthingz-ui-{commit}.tar.gz")
    });
    let helper = source_path("SMALLTHINGZ_UI_HELPER", "--stage-pin", |digest| {
        format!("smallthingz-stage-{digest}.py")
    });
    let staged = Command::new("python3")
        .args([
            "-I",
            "-B",
            "scripts/stage_ui.py",
            "--archive",
            &archive,
            "--helper",
            &helper,
        ])
        .stderr(std::process::Stdio::inherit())
        .output()
        .expect("Python 3.9+ required to verify SmallThingz/ui");
    assert!(staged.status.success(), "failed to stage SmallThingz/ui");
    let root = String::from_utf8(staged.stdout).unwrap();
    let root = root.strip_suffix('\n').unwrap();
    assert!(!root.contains(['\r', '\n']), "invalid stage path");
    let ui = std::path::PathBuf::from(root);
    let app = ui.join("native/applications/myted");
    let includes = ui.join("qt/include");
    println!("cargo:rerun-if-changed={}", app.display());
    println!("cargo:rerun-if-changed={}", includes.display());
    let headers = query("QT_INSTALL_HEADERS");
    let resource =
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("myted_resource.cpp");
    let rcc = std::path::PathBuf::from(query("QT_INSTALL_LIBEXECS")).join("rcc");
    assert!(
        Command::new(rcc)
            .args(["-name", "myted"])
            .arg(app.join("resources/myted_icon.qrc"))
            .arg("-o")
            .arg(&resource)
            .status()
            .unwrap()
            .success()
    );
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .flag("-fPIC")
        .include(includes)
        .file(resource)
        .include(&headers);
    for module in ["QtCore", "QtGui", "QtWidgets", "QtConcurrent"] {
        build.include(format!("{headers}/{module}"));
    }
    if std::env::var_os("CARGO_FEATURE_QA_FIXTURES").is_some() {
        // Keep the verified shared source tree immutable. Only the QA
        // translation unit sees the corrected menu frame/row pixel probes.
        let patch = "tests/theme-regions.patch";
        println!("cargo:rerun-if-changed={patch}");
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let fixture = out.join("qt_checks.hpp");
        let status = Command::new("patch")
            .args(["--batch", "--forward", "--fuzz=0", "-i", patch, "-o"])
            .arg(&fixture)
            .arg(app.join("tests/qt_checks.hpp"))
            .status()
            .expect("patch is required for QA fixtures");
        assert!(status.success(), "theme-region fixture patch failed");
        let source = std::fs::read_to_string(app.join("src/ui.cpp")).unwrap();
        let include = r#"#include "../tests/qt_checks.hpp""#;
        assert_eq!(source.matches(include).count(), 1);
        let qa = out.join("ui.cpp");
        std::fs::write(&qa, source.replace(include, r#"#include "qt_checks.hpp""#)).unwrap();
        build.define("MYTED_QA_FIXTURES", None).include(app.join("src")).file(qa);
    } else {
        build.file(app.join("src/ui.cpp"));
    }
    build.compile("myted_ui");
    println!(
        "cargo:rustc-link-search=native={}",
        query("QT_INSTALL_LIBS")
    );
    for lib in ["Qt6Widgets", "Qt6Gui", "Qt6Core", "Qt6Concurrent"] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
