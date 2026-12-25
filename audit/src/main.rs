//! `meridian-audit` alone, without the app: the same offline receipt verifier, from the same source files.
//! It builds on Linux. On Windows the release has the one of `src-tauri`.

// The shared files hold more than the verifier uses.
#[allow(dead_code)]
#[path = "../../src-tauri/src/audit.rs"]
mod audit;
#[allow(dead_code)]
#[path = "../../src-tauri/src/console.rs"]
mod console;
#[allow(dead_code)]
#[path = "../../src-tauri/src/hw_meta.rs"]
mod hw_meta;
#[path = "../../src-tauri/src/integrity.rs"]
mod integrity;
#[allow(dead_code)]
#[path = "../../src-tauri/src/pc_info.rs"]
mod pc_info;
#[allow(dead_code)]
#[path = "../../src-tauri/src/receipt.rs"]
mod receipt;

use console::PRESENTMON_SHA256;

/// The names of the app that the shared files use.
mod freecam {
    pub use crate::console::{Console, TRACK};
    #[cfg(test)]
    pub use crate::console::REFERENCE_TRACK_SHA256;
}
const KIT_DIR: &str = "activity-kit";
/// Only the app has a kit beside it.
fn find_bundled_assets_root(_project: &serde_json::Value) -> Option<std::path::PathBuf> {
    None
}

fn main() {
    std::process::exit(integrity::audit_cli_main(std::env::args().skip(1).collect()));
}
