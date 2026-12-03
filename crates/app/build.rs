//! Windows: embeds the app icon (resource ID 1, which gpui also loads for its windows) and the
//! version info Explorer, Task Manager and installers show. Nothing on other targets.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../packaging/windows/deskbridge.ico");
    // The build script runs on the host, so ask Cargo about the target, not cfg!(windows).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../../packaging/windows/deskbridge.ico")
        .set("ProductName", "Deskbridge")
        .set("FileDescription", "Deskbridge")
        .set("InternalName", "deskbridge")
        .set("OriginalFilename", "deskbridge.exe")
        .set("CompanyName", "Deskbridge")
        .set("LegalCopyright", "Copyright (c) 2026 the Deskbridge contributors. MIT License.")
        .set("ProductVersion", &version)
        .set("FileVersion", &version);
    if let Err(e) = res.compile() {
        // A missing resource compiler shouldn't stop a development build; release CI checks
        // the version info is there.
        println!("cargo:warning=could not embed the Windows icon and version info: {e}");
    }
}
