fn main() {
    println!("cargo:rerun-if-changed=sftpier.manifest");
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("sftpier.manifest");
    println!("cargo:rustc-link-arg-bin=sftpier=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=sftpier=/MANIFESTINPUT:{}",
        manifest.display()
    );
}
