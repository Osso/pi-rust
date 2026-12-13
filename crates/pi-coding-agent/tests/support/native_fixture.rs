use std::path::{Path, PathBuf};

pub fn compile(directory: &Path, source: &str, output: &str) -> PathBuf {
    // The test binary may have been built in another checkout.
    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory");
    let library = directory.join(output);
    let compiled = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(&library)
        .arg(Path::new(&package).join("tests/support").join(source))
        .arg("-ldl")
        .output()
        .expect("run C compiler for test fixture");
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    library
}
