// std-only placeholder. Once Cargo.toml gains
//   [target.'cfg(windows)'.build-dependencies]
//   winresource.workspace = true
// replace this file with packaging/windows/build.rs.winresource (icon + version info).
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
}
