#[path = "native_fixture.rs"]
mod native_fixture;

pub fn compile(directory: &std::path::Path) -> std::path::PathBuf {
    native_fixture::compile(directory, "passwd_failure.c", "passwd-failure.so")
}
