fn main() {
    println!("cargo:rerun-if-changed=sftpier.manifest");
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        // Windows 10 ships the UCRT. Keep the compiler-specific VCRuntime static.
        println!("cargo:rustc-link-arg-bin=sftpier=/NODEFAULTLIB:libucrt.lib");
        println!("cargo:rustc-link-arg-bin=sftpier=/DEFAULTLIB:ucrt.lib");
    }
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("sftpier.manifest");
    println!("cargo:rustc-link-arg-bin=sftpier=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=sftpier=/MANIFESTINPUT:{}",
        manifest.display()
    );
}
