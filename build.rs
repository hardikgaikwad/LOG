//! Gives the Windows exe its icon and the name shown in Task Manager and file properties.

fn main() {
    println!("cargo:rerun-if-changed=assets/log.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        // Load DLLs from System32 only; see `_load_config_used` in src/win.rs.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/log.ico")
        .set("ProductName", "LOG")
        .set("FileDescription", "LOG")
        .set("OriginalFilename", "LOG.exe");
    // Needs windres (GNU) or rc.exe (MSVC). Without it the app still works, just without
    // an icon; scripts/package.ps1 refuses to ship such a build.
    if let Err(e) = res.compile() {
        println!("cargo:warning=building without an icon: {e}");
    }
}
