//! Derives the build version (`AH_BUILD_VERSION`) the binary reports; the logic is shared with ah-engine.
#[path = "../ah-engine/build_support/buildver.rs"]
mod buildver;

fn main() {
    println!("cargo:rerun-if-changed=src");
    buildver::emit();
    // The launcher's bootstrap classifier is generated from its one editable source. The engine still loads all
    // policy from disk; this small fallback is needed only when that policy cannot be read during recovery.
    let source = "../plugins/anti-hall/engine/defaults/dispatch.toml";
    println!("cargo:rerun-if-changed={source}");
    let text = std::fs::read_to_string(source).expect("read bootstrap classifier source");
    let mut selected = false;
    let mut fallback = String::new();
    for line in text.lines() {
        if line.starts_with('[') {
            selected = matches!(line, "[dispatch.capacity_hold]" | "[dispatch.failure_mode]");
        }
        if selected {
            fallback.push_str(line);
            fallback.push('\n');
        }
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out.join("capacity-defaults.toml"), fallback).expect("write bootstrap classifier");
}
