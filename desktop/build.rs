fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // The prebuilt WebRTC archive's Wayland capture code uses GIO.
        for library in ["gio-2.0", "gobject-2.0", "glib-2.0"] {
            println!("cargo:rustc-link-lib={library}");
        }
    }
}
