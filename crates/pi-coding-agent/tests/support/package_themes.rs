use std::path::Path;

pub fn install(package: &Path) {
    // A shared target can reuse a binary built in another checkout.
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory");
    let source = Path::new(&manifest).join("theme");
    let target = package.join("theme");
    std::fs::create_dir_all(&target).expect("theme directory");
    for entry in std::fs::read_dir(source).expect("theme entries") {
        let entry = entry.expect("theme entry");
        std::fs::copy(entry.path(), target.join(entry.file_name())).expect("theme file copy");
    }
}
