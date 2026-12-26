use std::process::Command;
fn query(key: &str) -> String {
    let out = Command::new("qmake6")
        .args(["-query", key])
        .output()
        .expect("Qt 6 development tools required");
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().into()
}
fn main() {
    println!("cargo:rerun-if-changed=ui.lock");
    println!("cargo:rerun-if-changed=scripts/stage_ui.py");
    println!("cargo:rerun-if-env-changed=SMALLTHINGZ_UI_ARCHIVE");
    let archive = match std::env::var("SMALLTHINGZ_UI_ARCHIVE") {
        Ok(path) => path,
        Err(std::env::VarError::NotPresent) => {
            let pin = Command::new("python3")
                .args(["scripts/stage_ui.py", "--pin"])
                .stderr(std::process::Stdio::inherit())
                .output()
                .expect("Python 3.9+ required to read ui.lock");
            assert!(pin.status.success(), "invalid ui.lock");
            let fields = String::from_utf8(pin.stdout).unwrap();
            let (commit, _) = fields.split_once(' ').unwrap();
            format!("smallthingz-ui-{commit}.tar.gz")
        }
        Err(e) => panic!("invalid archive path: {e}"),
    };
    assert!(!archive.contains(['\r', '\n']), "invalid archive path");
    println!("cargo:rerun-if-changed={archive}");
    let staged = Command::new("python3")
        .args(["scripts/stage_ui.py", "--archive", &archive])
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
            .args(["-name", "myted", "packaging/myted.qrc", "-o"])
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
        .file(app.join("src/ui.cpp"))
        .file(resource)
        .include(&headers);
    for module in ["QtCore", "QtGui", "QtWidgets", "QtConcurrent"] {
        build.include(format!("{headers}/{module}"));
    }
    build.compile("myted_ui");
    println!(
        "cargo:rustc-link-search=native={}",
        query("QT_INSTALL_LIBS")
    );
    for lib in ["Qt6Widgets", "Qt6Gui", "Qt6Core", "Qt6Concurrent"] {
        println!("cargo:rustc-link-lib={lib}");
    }
    println!("cargo:rerun-if-changed=packaging/myted.svg");
    println!("cargo:rerun-if-changed=packaging/myted.qrc");
}
