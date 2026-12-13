fn main() {
    // app.manifest: common controls v6, Windows 10/11, and `asInvoker`. The app starts with the
    // user's own rights in every build; release builds then ask UAC themselves (src/elevation.rs),
    // so "否" still opens the app in normal-rights mode.
    let attrs = tauri_build::Attributes::new()
        .windows_attributes(tauri_build::WindowsAttributes::new().app_manifest(include_str!("app.manifest")));
    println!("cargo:rerun-if-changed=app.manifest");
    tauri_build::try_build(attrs).expect("failed to run tauri build script");
}
