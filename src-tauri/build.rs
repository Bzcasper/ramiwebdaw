fn main() {
    // tauri-build does not watch the icons, so a new one kept the old icon in the exe.
    println!("cargo:rerun-if-changed=icons");
    tauri_build::build()
}
