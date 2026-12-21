// Gives the Windows executable its icon and version details, as upstream's build does.
fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("icons/icon.ico")
        .set("ProductName", "Dora Bench")
        .set("FileDescription", "Dora Bench");
    resource.compile().expect("Windows resources");
}
