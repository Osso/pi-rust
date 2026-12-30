//! Real-filesystem tests, including a writer process killed mid-save.

use super::*;

use std::process::Command;
use std::time::{Duration, Instant};

const CHILD_TARGET_ENV: &str = "PI_ATOMIC_FILE_TEST_CHILD_TARGET";

fn big_json(fill: char) -> Vec<u8> {
    format!("{{\"padding\":\"{}\"}}", fill.to_string().repeat(24 * 1024 * 1024)).into_bytes()
}

/// Child half of `a_writer_killed_mid_save_leaves_the_old_or_the_new_file`: saves forever.
#[test]
#[ignore = "runs only as the child process of the kill test"]
fn writer_child_saves_until_killed() {
    let Some(target) = std::env::var_os(CHILD_TARGET_ENV) else {
        return;
    };
    let contents = [big_json('a'), big_json('b')];
    for content in contents.iter().cycle() {
        replace_file_atomically(Path::new(&target), content, None).unwrap();
    }
}

#[test]
fn a_writer_killed_mid_save_leaves_the_old_or_the_new_file() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("settings.json");
    let (first, second) = (big_json('a'), big_json('b'));
    fs::write(&target, &first).unwrap();
    for delay_ms in [40, 90, 150, 230, 320] {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "utils::atomic_file::tests::writer_child_saves_until_killed",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD_TARGET_ENV, &target)
            .spawn()
            .unwrap();
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(delay_ms) {
            std::thread::sleep(Duration::from_millis(1));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        let saved = fs::read(&target).unwrap();
        assert!(
            saved == first || saved == second,
            "after a kill at {delay_ms} ms the file held {} bytes of neither save",
            saved.len()
        );
    }
    let live_writer = directory
        .path()
        .join(format!(".settings.json.tmp-{}-999", std::process::id()));
    fs::write(&live_writer, b"in flight").unwrap();
    replace_file_atomically(&target, b"{}", None).unwrap();
    fs::remove_file(&live_writer).expect("a temp file of a live writer is left alone");
    let leftovers: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name != "settings.json")
        .collect();
    assert_eq!(
        leftovers,
        Vec::<std::ffi::OsString>::new(),
        "the next save removes killed temp files"
    );
}

#[test]
fn a_reader_that_opened_the_file_before_a_save_reads_the_complete_old_content() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("auth.json");
    fs::write(&target, b"{\"old\":true}").unwrap();
    let reader = fs::File::open(&target).unwrap();

    replace_file_atomically(&target, b"{\"new\":true}", None).unwrap();

    assert_eq!(io::read_to_string(reader).unwrap(), "{\"old\":true}");
    assert_eq!(fs::read(&target).unwrap(), b"{\"new\":true}");
}

#[test]
fn a_symlinked_file_keeps_its_link_and_the_target_gets_the_content() {
    let directory = tempfile::tempdir().unwrap();
    let real = directory.path().join("synced/auth.json");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    fs::write(&real, b"{}").unwrap();
    let link = directory.path().join("auth.json");
    std::os::unix::fs::symlink("synced/auth.json", &link).unwrap();

    replace_file_atomically(&link, b"{\"saved\":1}", Some(0o600)).unwrap();

    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(fs::read(&real).unwrap(), b"{\"saved\":1}");
    assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn permissions_are_forced_by_mode_or_kept_from_the_existing_file() {
    let directory = tempfile::tempdir().unwrap();
    let forced = directory.path().join("auth.json");
    fs::write(&forced, b"{}").unwrap();
    fs::set_permissions(&forced, fs::Permissions::from_mode(0o644)).unwrap();
    replace_file_atomically(&forced, b"{\"a\":1}", Some(0o600)).unwrap();
    assert_eq!(fs::metadata(&forced).unwrap().permissions().mode() & 0o777, 0o600);

    let kept = directory.path().join("settings.json");
    fs::write(&kept, b"{}").unwrap();
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o640)).unwrap();
    replace_file_atomically(&kept, b"{\"b\":1}", None).unwrap();
    assert_eq!(fs::metadata(&kept).unwrap().permissions().mode() & 0o777, 0o640);
}

#[test]
fn a_read_only_file_still_refuses_the_save() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("settings.json");
    fs::write(&target, b"{\"keep\":1}").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o444)).unwrap();

    let error = replace_file_atomically(&target, b"{}", None).unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(fs::read(&target).unwrap(), b"{\"keep\":1}");
}

#[test]
fn a_chain_of_as_many_symlinks_as_linux_follows_is_saved_through() {
    let temp = tempfile::tempdir().unwrap();
    // A symlink in the path of the temp directory counts toward the kernel's limit too.
    let directory = temp.path().canonicalize().unwrap();
    let real = directory.join("settings.json");
    fs::write(&real, b"{}").unwrap();
    let mut previous = "settings.json".to_owned();
    for hop in 0..MAX_SYMLINK_HOPS {
        let name = format!("link-{hop}");
        std::os::unix::fs::symlink(&previous, directory.join(&name)).unwrap();
        previous = name;
    }
    let outer = directory.join(&previous);
    assert_eq!(fs::read(&outer).unwrap(), b"{}", "Linux opens the chain");

    replace_file_atomically(&outer, b"{\"a\":1}", None).unwrap();

    assert_eq!(fs::read(&real).unwrap(), b"{\"a\":1}");
    assert!(fs::symlink_metadata(&outer).unwrap().file_type().is_symlink());
}
