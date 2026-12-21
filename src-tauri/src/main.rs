#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The window and backend live in this binary crate so cargo-hot can patch
// saved edits. A separate library target is invisible to the thin rebuild.
include!("studio.rs");

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--fairkit-collect") {
        let mut config = None;
        while let Some(arg) = args.next() {
            if arg == "--config" {
                config = args.next();
            }
        }
        let code = match config {
            Some(path) => collect_fairkit(std::path::Path::new(&path)),
            None => {
                eprintln!("--config is required");
                2
            }
        };
        std::process::exit(code);
    }
    run()
}
