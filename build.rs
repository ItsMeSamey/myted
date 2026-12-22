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
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .flag("-fPIC")
        .file("src/ui.cpp")
        .include(&headers);
    for module in ["QtCore", "QtGui", "QtWidgets", "QtNetwork"] {
        build.include(format!("{headers}/{module}"));
    }
    build.compile("myted_ui");
    println!(
        "cargo:rustc-link-search=native={}",
        query("QT_INSTALL_LIBS")
    );
    for lib in ["Qt6Widgets", "Qt6Gui", "Qt6Core", "Qt6Network"] {
        println!("cargo:rustc-link-lib={lib}");
    }
    println!("cargo:rerun-if-changed=src/ui.cpp");
}
