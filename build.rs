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
        .file("src/ui.cpp")
        .file(resource)
        .include(&headers);
    for module in ["QtCore", "QtGui", "QtWidgets", "QtNetwork", "QtConcurrent"] {
        build.include(format!("{headers}/{module}"));
    }
    build.compile("myted_ui");
    println!(
        "cargo:rustc-link-search=native={}",
        query("QT_INSTALL_LIBS")
    );
    for lib in [
        "Qt6Widgets",
        "Qt6Gui",
        "Qt6Core",
        "Qt6Network",
        "Qt6Concurrent",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
    println!("cargo:rerun-if-changed=src/ui.cpp");
    println!("cargo:rerun-if-changed=packaging/myted.svg");
    println!("cargo:rerun-if-changed=packaging/myted.qrc");
}
