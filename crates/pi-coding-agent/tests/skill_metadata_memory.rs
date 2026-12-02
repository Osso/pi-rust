//! Separate test process: concurrent tests would change the anonymous-memory sample.
#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;

use pi_coding_agent_tools::core::skills::{LoadSkillsFromDirOptions, load_skills_from_dir};

const NAME: &str = "retained-skill-metadata";
const DESCRIPTION: &str = "Description for the retained skill metadata test.";
const LOAD_COUNT: usize = 24;
const BODY_BYTES: usize = 270_000;

fn anonymous_bytes() -> usize {
    let rollup = fs::read_to_string("/proc/self/smaps_rollup").unwrap();
    let kib = rollup.lines().find_map(|line| line.strip_prefix("Anonymous:")).unwrap();
    kib.trim().strip_suffix(" kB").unwrap().parse::<usize>().unwrap() * 1024
}

fn check_loaded_metadata(root: &Path) {
    let dir = root.join(NAME);
    let file = dir.join("SKILL.md");
    let options = LoadSkillsFromDirOptions {
        dir: root.to_str().unwrap().into(),
        source: "test".into(),
    };
    // Warm the parser and allocator before measuring growth from keeping successive loads.
    drop(load_skills_from_dir(&options).unwrap());
    let before = anonymous_bytes();
    let held: Vec<_> = (0..LOAD_COUNT)
        .map(|_| load_skills_from_dir(&options).unwrap())
        .collect();
    let after = anonymous_bytes();
    for result in &held {
        assert!(result.diagnostics.is_empty());
        let [skill] = result.skills.as_slice() else {
            panic!("expected one skill")
        };
        assert_eq!(skill.name, NAME);
        assert_eq!(skill.description, DESCRIPTION);
        assert_eq!(skill.base_dir, dir.to_str().unwrap());
        assert_eq!(skill.file_path, file.to_str().unwrap());
    }
    let growth = after.saturating_sub(before);
    eprintln!("anonymous bytes: warm={before}, holding {LOAD_COUNT} loads={after}");
    assert!(growth < LOAD_COUNT * BODY_BYTES / 2, "grew by {growth} bytes");
}

#[test]
fn keeping_skill_metadata_does_not_keep_the_file_bodies() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(NAME);
    fs::create_dir(&dir).unwrap();
    let header = format!("---\nname: {NAME}\ndescription: {DESCRIPTION}\n---\n");
    fs::write(dir.join("SKILL.md"), header + &"x".repeat(BODY_BYTES)).unwrap();
    check_loaded_metadata(root.path());
}
