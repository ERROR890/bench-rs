//! Dora Bench without its window, for scripts and other programs. The app itself has no console output on Windows.
fn main() {
    std::process::exit(bench_studio_lib::cli_main(std::env::args().skip(1).collect()));
}
