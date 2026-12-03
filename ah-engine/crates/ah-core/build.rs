//! Compile the macOS process probe against the SDK's kinfo_proc layout.
use std::path::PathBuf;
use std::process::Command;

fn run(command: &mut Command) {
    match command.status() {
        Ok(status) if status.success() => {}
        result => {
            eprintln!("{command:?}: {result:?}");
            std::process::exit(1);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=src/procid_macos.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let (Ok(out), Ok(target)) = (std::env::var("OUT_DIR"), std::env::var("TARGET")) else {
        eprintln!("missing Cargo build environment");
        std::process::exit(1);
    };
    let out = PathBuf::from(out);
    let object = out.join("procid_macos.o");
    let archive = out.join("libah_procid.a");
    run(Command::new("xcrun")
        .args(["--sdk", "macosx", "clang", "-target", &target, "-Wall", "-Wextra", "-Werror", "-c", "src/procid_macos.c", "-o"])
        .arg(&object));
    run(Command::new("xcrun").args(["ar", "crs"]).arg(archive).arg(object));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ah_procid");
}
