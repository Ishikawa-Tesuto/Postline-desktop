fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=native/screen_audio_windows.cpp");
        cc::Build::new()
            .cpp(true)
            .file("native/screen_audio_windows.cpp")
            .flag_if_supported("/std:c++17")
            .flag_if_supported("/EHsc")
            .compile("postline_screen_audio_windows");
        for library in ["ole32", "mmdevapi"] {
            println!("cargo:rustc-link-lib={library}");
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // The prebuilt WebRTC archive's Wayland capture code uses GIO.
        for library in ["gio-2.0", "gobject-2.0", "glib-2.0"] {
            println!("cargo:rustc-link-lib={library}");
        }
    }
}
