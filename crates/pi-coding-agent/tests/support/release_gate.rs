//! A detached fixture can outlive its test. Stop it if the test never releases it.
use std::path::Path;

pub fn wait_for_release(release: &Path, polls: usize) -> String {
    let path = release.to_str().unwrap().replace('\'', "'\\''");
    format!("i=0; while [ ! -e '{path}' ]; do [ \"$i\" -lt {polls} ] || exit 3; sleep 0.02; i=$((i+1)); done")
}
