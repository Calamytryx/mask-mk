fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    // Windows build: embed the icon and version info into the .exe
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icon.ico")
            .set("ProductName", "mask.mk")
            .set("FileDescription", "mask.mk")
            .set("CompanyName", "calamytryx")
            .set("LegalCopyright", "calamytryx")
            .set("OriginalFilename", "mask-mk.exe");
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed Windows resources: {e}");
        }
    }
}
