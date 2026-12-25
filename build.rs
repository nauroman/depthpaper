fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/DepthPaper.ico");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{dir}\\app.manifest");
        // Icon 1 and the file properties.
        winresource::WindowsResource::new()
            .set_icon("assets/DepthPaper.ico")
            .set("ProductName", "DepthPaper")
            .set("FileDescription", "DepthPaper")
            .set("LegalCopyright", "\u{a9} 2026 Roman Naumov")
            .compile()
            .expect("icon and version of the program");
    }
}
