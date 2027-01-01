fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=src/macos_mic.m");
        cc::Build::new()
            .file("src/macos_mic.m")
            .flag("-fobjc-arc")
            .compile("macos_mic");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
    tauri_build::build()
}
