use pi_js_compat::js_json::JsString;
use std::fs;

use pi_coding_agent::core::tools::output_accumulator::{OutputAccumulator, OutputAccumulatorOptions, SnapshotOptions};
use pi_coding_agent::core::tools::truncate::{DEFAULT_MAX_BYTES, TruncatedBy, TruncationOptions, truncate_tail};

fn accumulator(options: OutputAccumulatorOptions) -> OutputAccumulator {
    OutputAccumulator::new(options)
}

#[test]
fn appends_utf8_across_chunk_boundaries() {
    let mut output = accumulator(OutputAccumulatorOptions::default());

    output.append(&[b'a', 0xE2, 0x82]).unwrap();
    output.append(&[0xAC, b'b']).unwrap();
    output.finish().unwrap();

    let snapshot = output.snapshot(SnapshotOptions::default()).unwrap();
    assert_eq!(snapshot.content, "a€b");
    assert_eq!(snapshot.truncation.total_bytes, 5);
    assert_eq!(snapshot.truncation.total_lines, 1);
    assert!(!snapshot.truncation.truncated);
    assert_eq!(snapshot.full_output_path, None);
}

#[test]
fn strips_a_leading_bom_across_chunk_boundaries_but_not_later() {
    let mut whole = accumulator(OutputAccumulatorOptions::default());
    whole.append(&[0xEF, 0xBB, 0xBF, b'a']).unwrap();
    whole.finish().unwrap();
    assert_eq!(whole.snapshot(SnapshotOptions::default()).unwrap().content, "a");

    let mut split = accumulator(OutputAccumulatorOptions::default());
    split.append(&[0xEF]).unwrap();
    split.append(&[0xBB]).unwrap();
    split.append(&[0xBF]).unwrap();
    split.finish().unwrap();
    assert_eq!(split.snapshot(SnapshotOptions::default()).unwrap().content, "");

    let mut later = accumulator(OutputAccumulatorOptions::default());
    later.append(&[b'A', 0xEF, 0xBB, 0xBF]).unwrap();
    later.finish().unwrap();
    assert_eq!(later.snapshot(SnapshotOptions::default()).unwrap().content, "A\u{FEFF}");
}

#[test]
fn counts_lines_and_the_open_line_bytes() {
    let mut output = accumulator(OutputAccumulatorOptions::default());

    output.append(b"one\ntwo").unwrap();
    assert_eq!(output.last_line_bytes(), 3);
    output.append(b"\nthree").unwrap();
    assert_eq!(output.last_line_bytes(), 5);
    output.finish().unwrap();

    let snapshot = output.snapshot(SnapshotOptions::default()).unwrap();
    assert_eq!(snapshot.truncation.total_lines, 3);
    assert_eq!(snapshot.content, "one\ntwo\nthree");
}

#[test]
fn ended_line_bytes_survive_terminating_newlines_and_reset_on_new_input() {
    let mut output = accumulator(OutputAccumulatorOptions::default());

    output.append(b"one\n").unwrap();
    assert_eq!(output.last_line_bytes(), 3);
    output.append(b"two\nthree\nlast").unwrap();
    assert_eq!(output.last_line_bytes(), 4);
    output.append(b"\n").unwrap();
    assert_eq!(output.last_line_bytes(), 4);
    output.append(b"next!").unwrap();
    assert_eq!(output.last_line_bytes(), 5);
}

#[test]
fn final_newline_does_not_trigger_truncation_or_temp_file_spill() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full.log");
    let content = format!("{}\n", "x".repeat(DEFAULT_MAX_BYTES));
    assert_eq!(content.len(), DEFAULT_MAX_BYTES + 1);
    let mut output = OutputAccumulator::new_with_temp_file_path(
        OutputAccumulatorOptions::default(),
        JsString::from(path.to_str().unwrap()),
    );
    output.append(content.as_bytes()).unwrap();
    output.finish().unwrap();

    let snapshot = output
        .snapshot(SnapshotOptions {
            persist_if_truncated: true,
        })
        .unwrap();

    assert_eq!(snapshot.content, content);
    assert!(!snapshot.truncation.truncated);
    assert_eq!(snapshot.truncation.total_lines, 1);
    assert_eq!(snapshot.truncation.total_bytes, DEFAULT_MAX_BYTES + 1);
    assert_eq!(snapshot.truncation.output_bytes, DEFAULT_MAX_BYTES + 1);
    assert_eq!(snapshot.full_output_path, None);
    assert!(!path.exists());
}

#[test]
fn keeps_a_trimmed_final_line_when_its_newline_arrives_in_a_later_chunk() {
    const LINE_BYTES: usize = 50_000;
    const CHUNK_BYTES: usize = LINE_BYTES / 2;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full.log");
    let line = vec![b'x'; LINE_BYTES];
    let mut output = OutputAccumulator::new_with_temp_file_path(
        OutputAccumulatorOptions::default(),
        JsString::from(path.to_str().unwrap()),
    );

    output.append(&line[..CHUNK_BYTES]).unwrap();
    output.append(&line[CHUNK_BYTES..]).unwrap();
    output.append(b"\n").unwrap();
    assert_eq!(output.last_line_bytes(), LINE_BYTES);
    output.finish().unwrap();

    let snapshot = output.snapshot(SnapshotOptions::default()).unwrap();
    assert_eq!(snapshot.content, "x".repeat(DEFAULT_MAX_BYTES));
    assert!(snapshot.truncation.truncated);
    assert_eq!(snapshot.truncation.truncated_by, Some(TruncatedBy::Bytes));
    assert_eq!(snapshot.truncation.total_lines, 1);
    assert_eq!(snapshot.truncation.total_bytes, LINE_BYTES + 1);
    assert_eq!(snapshot.truncation.output_bytes, DEFAULT_MAX_BYTES);
    assert!(snapshot.truncation.last_line_partial);
    assert_eq!(snapshot.full_output_path, Some(JsString::from(path.to_str().unwrap())));

    output.close_temp_file().unwrap();
    let mut original = line;
    original.push(b'\n');
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn keeps_only_the_rolling_tail_for_snapshots() {
    let mut output = accumulator(OutputAccumulatorOptions {
        max_lines: 3.0,
        max_bytes: 16.0,
        ..OutputAccumulatorOptions::default()
    });
    output
        .append(b"line-0\nline-1\nline-2\nline-3\nline-4\nline-5")
        .unwrap();
    output.finish().unwrap();

    let snapshot = output.snapshot(SnapshotOptions::default()).unwrap();

    assert_eq!(snapshot.content, "line-4\nline-5");
    assert_eq!(snapshot.truncation.total_lines, 6);
    assert_eq!(snapshot.truncation.truncated_by, Some(TruncatedBy::Bytes));
    assert!(snapshot.truncation.truncated);
}

#[test]
fn snapshot_truncation_uses_tail_limits_and_full_counts() {
    let mut output = accumulator(OutputAccumulatorOptions {
        max_lines: 2.0,
        max_bytes: 1_024.0,
        ..OutputAccumulatorOptions::default()
    });
    output.append(b"a\nb\nc\n").unwrap();
    output.finish().unwrap();

    let snapshot = output.snapshot(SnapshotOptions::default()).unwrap();
    let tail = truncate_tail(
        "a\nb\nc\n",
        TruncationOptions {
            max_lines: 2.0,
            max_bytes: 1_024.0,
        },
    );

    assert_eq!(snapshot.truncation.content, tail.content);
    assert_eq!(snapshot.truncation.total_lines, 3);
    assert_eq!(snapshot.truncation.output_lines, tail.output_lines);
}

#[test]
fn persists_truncated_output_to_the_configured_temp_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full.log");
    let mut output = OutputAccumulator::new_with_temp_file_path(
        OutputAccumulatorOptions {
            max_lines: 2.0,
            max_bytes: 1_024.0,
            ..OutputAccumulatorOptions::default()
        },
        JsString::from(path.to_str().unwrap()),
    );
    output.append(b"a\nb\nc\n").unwrap();
    output.finish().unwrap();

    let snapshot = output
        .snapshot(SnapshotOptions {
            persist_if_truncated: true,
        })
        .unwrap();

    assert_eq!(
        snapshot.full_output_path.as_ref(),
        Some(JsString::from(path.to_str().unwrap())).as_ref()
    );
    assert_eq!(fs::read(&path).unwrap(), b"a\nb\nc\n");
}

#[test]
fn does_not_create_a_temp_file_when_the_snapshot_is_not_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full.log");
    let mut output = OutputAccumulator::new_with_temp_file_path(
        OutputAccumulatorOptions::default(),
        JsString::from(path.to_str().unwrap()),
    );
    output.append(b"a\n").unwrap();
    output.finish().unwrap();

    let snapshot = output
        .snapshot(SnapshotOptions {
            persist_if_truncated: true,
        })
        .unwrap();

    assert_eq!(snapshot.full_output_path, None);
    assert!(!path.exists());
}

#[test]
fn persists_all_raw_chunks_once_the_output_exceeds_the_limits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("full.log");
    let mut output = OutputAccumulator::new_with_temp_file_path(
        OutputAccumulatorOptions {
            max_lines: 1.0,
            max_bytes: 1_024.0,
            ..OutputAccumulatorOptions::default()
        },
        JsString::from(path.to_str().unwrap()),
    );
    output.append(b"a\n").unwrap();
    output.append(b"b\n").unwrap();
    output.finish().unwrap();

    let snapshot = output
        .snapshot(SnapshotOptions {
            persist_if_truncated: true,
        })
        .unwrap();

    assert_eq!(
        snapshot.full_output_path.as_ref(),
        Some(JsString::from(path.to_str().unwrap())).as_ref()
    );
    assert_eq!(fs::read(&path).unwrap(), b"a\nb\n");
}

#[test]
fn appending_after_finish_fails() {
    let mut output = accumulator(OutputAccumulatorOptions::default());
    output.finish().unwrap();
    let error = output.append(b"late").unwrap_err();
    assert_eq!(error.message, "Cannot append to a finished output accumulator");
    assert_eq!(error.name, "Error");
}

#[test]
fn finish_is_idempotent_and_flushes_pending_bytes() {
    let mut output = accumulator(OutputAccumulatorOptions::default());
    output.append(&[0xE2, 0x82]).unwrap();
    output.finish().unwrap();
    output.finish().unwrap();

    assert_eq!(output.snapshot(SnapshotOptions::default()).unwrap().content, "\u{FFFD}");
}

fn compile_entropy_fixture(root: &std::path::Path) -> std::path::PathBuf {
    let library = root.join("accumulator-entropy.so");
    let package = std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory");
    let compiled = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(&library)
        .arg(std::path::Path::new(&package).join("tests/support/output_accumulator_entropy.c"))
        .arg("-ldl")
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    library
}

#[test]
fn accumulator_spill_reads_tmpdir_at_first_spill_and_keeps_path_after_close() {
    const CHILD: &str = "PI_ACCUMULATOR_TMPDIR_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = std::path::PathBuf::from(root);
        let after = root.join("after");
        let mut output = accumulator(OutputAccumulatorOptions {
            max_bytes: 1.0,
            temp_file_prefix: "gap-output".into(),
            ..Default::default()
        });
        pi_js_compat::process_env::set("TMPDIR", "");
        pi_js_compat::process_env::set("TMP", after.to_str().unwrap());
        output.append(b"payload").unwrap();
        output.finish().unwrap();
        let path = output
            .snapshot(SnapshotOptions::default())
            .unwrap()
            .full_output_path
            .unwrap();
        let file = std::path::PathBuf::from(path.to_utf8().unwrap());
        assert_eq!(file.parent(), Some(after.as_path()));
        let filename = file.file_name().unwrap().to_str().unwrap();
        let suffix = filename
            .strip_prefix("gap-output-")
            .unwrap()
            .strip_suffix(".log")
            .unwrap();
        assert_eq!(suffix.len(), 16);
        assert!(suffix.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        println!("ACCUMULATOR_SUFFIX:{suffix}");
        let mut another = accumulator(OutputAccumulatorOptions {
            max_bytes: 1.0,
            temp_file_prefix: "gap-output".into(),
            ..Default::default()
        });
        another.append(b"second spill").unwrap();
        another.finish().unwrap();
        let other_path = another
            .snapshot(SnapshotOptions::default())
            .unwrap()
            .full_output_path
            .unwrap();
        assert_ne!(other_path, path, "each spill must have its own random path");
        another.close_temp_file().unwrap();
        output.close_temp_file().unwrap();
        let moved = after.join("moved.log");
        fs::rename(&file, &moved).unwrap();
        pi_js_compat::process_env::set("TMPDIR", root.join("before").to_str().unwrap());
        let snapshot = output
            .snapshot(SnapshotOptions {
                persist_if_truncated: true,
            })
            .unwrap();
        assert_eq!(snapshot.full_output_path, Some(path));
        assert!(!file.exists(), "closed path must not be reopened");
        assert_eq!(fs::read(moved).unwrap(), b"payload");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let before = root.path().join("before");
    fs::create_dir(&before).unwrap();
    fs::create_dir(root.path().join("after")).unwrap();
    let library = compile_entropy_fixture(root.path());
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "output_accumulator::accumulator_spill_reads_tmpdir_at_first_spill_and_keeps_path_after_close",
            "--nocapture",
        ])
        .env("LD_PRELOAD", &library)
        .env(CHILD, root.path())
        .env("TMPDIR", before)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
    let suffix = stdout
        .lines()
        .find_map(|line| line.strip_prefix("ACCUMULATOR_SUFFIX:"))
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr
            .lines()
            .any(|line| line == format!("accumulator entropy: {suffix}")),
        "name not derived from eight OS random bytes: {stderr}"
    );
}

#[test]
fn masks_a_secret_split_across_chunks_in_the_text_and_the_private_spill_file() {
    pi_js_compat::process_env::set("ACCUMULATOR_API_KEY", "accumulator-secret-5b1e77");
    let mut output = accumulator(OutputAccumulatorOptions {
        max_bytes: 40.0,
        ..OutputAccumulatorOptions::default()
    });
    pi_js_compat::process_env::remove("ACCUMULATOR_API_KEY");
    output.append(b"first line\nkey=accumulator-sec").unwrap();
    let partial = output.snapshot(SnapshotOptions::default()).unwrap();
    assert_eq!(partial.content.to_utf8_lossy().trim_end(), "first line");
    output.append(b"ret-5b1e77\nlast line\n").unwrap();
    output.finish().unwrap();

    let snapshot = output.snapshot(SnapshotOptions::default()).unwrap();
    output.close_temp_file().unwrap();
    let path = pi_js_compat::js_json::encode_node_utf8(&snapshot.full_output_path.unwrap());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "first line\nkey=[secret:ACCUMULATOR_API_K\nlast line\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
