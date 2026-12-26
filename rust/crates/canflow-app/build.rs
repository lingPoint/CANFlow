fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=assets/canflow-rs.rc");
    println!("cargo:rerun-if-changed=assets/canflow-rs.ico");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    // cfg(windows) follows the host. GPUI's release build also needs fxc.exe
    // and the MSVC linker, so the supported package is produced on Windows.
    #[cfg(windows)]
    embed_windows_resources();
    #[cfg(not(windows))]
    println!(
        "cargo:warning=canflow-rs icon and version resource are embedded when building on Windows"
    );
}

#[cfg(windows)]
fn embed_windows_resources() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let ico = std::path::Path::new(&manifest_dir).join("assets/canflow-rs.ico");
    let template =
        std::fs::read_to_string(std::path::Path::new(&manifest_dir).join("assets/canflow-rs.rc"))
            .expect("read canflow-rs.rc");
    let ico_rc = ico.to_string_lossy().replace('\\', "/");
    if ico_rc.contains('"') {
        panic!("icon path contains a quote: {ico_rc}");
    }
    let version = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let version_commas = windows_file_version(&version);
    let generated = template
        .replace("assets/canflow-rs.ico", &ico_rc)
        .replace("@VERSION_COMMAS@", &version_commas)
        .replace("@VERSION@", &version);
    if generated.contains("@VERSION") {
        panic!("canflow-rs.rc still contains an unsubstituted version placeholder");
    }
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR");
    let rc_path = std::path::Path::new(&out_dir).join("canflow-rs.rc");
    std::fs::write(&rc_path, generated).expect("write generated rc");
    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .expect("embed canflow-rs icon and version resource");
}

#[cfg(windows)]
fn windows_file_version(version: &str) -> String {
    let mut parts: Vec<&str> = version.split('.').collect();
    if parts.is_empty() || parts.len() > 4 || parts.iter().any(|part| part.parse::<u16>().is_err()) {
        panic!("CARGO_PKG_VERSION must be a dotted numeric version, got {version}");
    }
    while parts.len() < 4 {
        parts.push("0");
    }
    parts.join(",")
}
