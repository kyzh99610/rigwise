fn main() {
    // app.manifest: common controls v6, Windows 10/11, and `asInvoker`. The app starts with the
    // user's own rights in every build; release builds then ask UAC themselves (src/elevation.rs),
    // so "否" still opens the app in normal-rights mode.
    let attrs = tauri_build::Attributes::new()
        .windows_attributes(tauri_build::WindowsAttributes::new().app_manifest(include_str!("app.manifest")));
    println!("cargo:rerun-if-changed=app.manifest");
    // The exe may run from a USB stick (src/portable.rs). DEPENDENTLOADFLAG: the libraries it is linked to come
    // from System32, whatever lies beside it. SWAPRUN: Windows reads it into memory as a whole first, so a stick
    // that is pulled out doesn't take the running program's code with it.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
        println!("cargo:rustc-link-arg-bins=/SWAPRUN:CD");
        // Windows' recovery environment lacks these two, and Windows doesn't start a program with a library missing.
        // The rescue mode (src/rescue.rs) calls nothing in them; lib.rs loads them first everywhere else.
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:pdh.dll");
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:msi.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
    tauri_build::try_build(attrs).expect("failed to run tauri build script");
}
