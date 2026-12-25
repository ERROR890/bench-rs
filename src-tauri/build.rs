use std::path::Path;
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() { build_flight_dll(); }
    tauri_build::build()
}

/// Builds `flight/dll`, which `src/flight` puts into the game, so that it always belongs to this program. Its C runtime is
/// linked in: the game brings none.
fn build_flight_dll() {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("cargo sets {name}"));
    let source = Path::new(&var("CARGO_MANIFEST_DIR")).join("../flight/dll");
    for file in ["Cargo.toml", "Cargo.lock", "src"] { println!("cargo:rerun-if-changed={}", source.join(file).display()); }
    let (folder, target) = (Path::new(&var("OUT_DIR")).join("flight-dll"), var("TARGET"));
    let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").ok().filter(|flags| !flags.is_empty()).map(|flags| flags + "\u{1f}").unwrap_or_default();
    let status = Command::new(var("CARGO")).args(["build", "--release", "--locked", "--target", &target, "--manifest-path"]).arg(source.join("Cargo.toml"))
        .arg("--target-dir").arg(&folder).env("CARGO_ENCODED_RUSTFLAGS", flags + "-Ctarget-feature=+crt-static").status();
    assert!(status.is_ok_and(|status| status.success()), "the flight DLL (flight/dll) does not build");
    println!("cargo:rustc-env=MERIDIAN_FLIGHT_DLL={}", folder.join(target).join("release").join("virage.dll").display());
}
