// Swap-in for rust/crates/nw-app/build.rs once Cargo.toml has:
//   [target.'cfg(windows)'.build-dependencies]
//   winresource.workspace = true        (workspace pin: winresource = "0.1.34")
fn main() {
    println!("cargo:rerun-if-changed=../../../packaging/windows/net-watch.ico");
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(windows)]
    {
        let v = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../../packaging/windows/net-watch.ico")
            .set("ProductName", "Net Watch")
            .set("FileDescription", "Net Watch")
            .set("CompanyName", "shawnbhs")
            .set("OriginalFilename", "net-watch.exe")
            .set("ProductVersion", &v)
            .set("FileVersion", &v);
        if let Err(e) = res.compile() {
            println!("cargo:warning=winresource failed: {e}");
        }
    }
}
