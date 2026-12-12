use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/sftpier.ico");
    println!("cargo:rerun-if-changed=assets/sftpier.rc");
    println!("cargo:rerun-if-env-changed=RC");
    let resource = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("sftpier.res");
    let status = Command::new(env::var_os("RC").unwrap_or_else(|| "rc.exe".into()))
        .args(["/nologo", "/fo"])
        .arg(&resource)
        .arg("assets/sftpier.rc")
        .status()
        .expect("Windows SDK rc.exe is required. Use scripts/cargo.ps1 or set RC.");
    assert!(status.success(), "Could not compile assets/sftpier.ico");
    println!("cargo:rustc-link-arg-bin=sftpier={}", resource.display());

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
