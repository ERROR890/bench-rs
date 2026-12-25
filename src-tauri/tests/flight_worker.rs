//! `meridian-cli.exe flight-worker`, the process of one flight, refuses what it cannot fly.
#![cfg(windows)]
use std::process::Command;

#[test]
fn a_request_it_cannot_fly_ends_with_the_code_for_it() {
    for (args, said) in [(&["--track"][..], "--track needs a value"), (&["--track", "virage-reference"], "--build is missing"), (&["--scout", "1"], "Unknown option: --scout"),
        (&["--track", "none", "--build", "x", "--game", "x", "--console", "series-s", "--runs", "x", "--cache", "x"], "Unknown track: none"),
        (&["--track", "virage-reference-v2", "--build", "x", "--game", "x", "--console", "series-s", "--runs", "x", "--cache", "x"], "Cannot find x")] {
        let output = Command::new(env!("CARGO_BIN_EXE_meridian-cli")).arg("flight-worker").args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(said), "{args:?}: {error}");
    }
}
