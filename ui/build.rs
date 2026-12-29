fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/app-icon.png");

    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut res = winresource::WindowsResource::new();
        // GPUI loads the window/taskbar icon via LoadImageW(..., PCWSTR(1 as _), IMAGE_ICON, ...),
        // so the icon MUST be embedded with integer resource ID "1".
        res.set_icon_with_id("assets/app.ico", "1");
        res.set("ProductName", "PICO DCS Gaze");
        res.set(
            "FileDescription",
            "Native OpenXR 3D Eye-Tracking Cockpit Cursor for DCS World VR",
        );
        res.compile().expect("Failed to compile Windows icon resource");
    }
}
