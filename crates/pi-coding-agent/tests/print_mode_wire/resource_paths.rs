//! Headless warnings for skill and prompt-template paths that cannot load (QA r142, user decisions 2026-12-11).

use super::*;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

const NON_UTF8_WARNING: &str = "Warning: name is not valid UTF-8; skipped";

fn non_utf8_path(dir: &Path, name: &[u8]) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    dir.join(OsStr::from_bytes(name))
}

/// Writes a prompt template and a skill whose file and directory names are not valid UTF-8.
fn write_non_utf8_resources(prompts: &Path, skills: &Path) {
    std::fs::write(
        non_utf8_path(prompts, b"bad\xffname.md"),
        "---\ndescription: tpl\n---\nX\n",
    )
    .unwrap();
    let skill_dir = non_utf8_path(skills, b"sk\xfeill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: nonutf-skill\ndescription: A skill.\n---\nBody\n",
    )
    .unwrap();
}

/// RPC `reload` returns the reloaded skill and prompt-template diagnostics and prints them on stderr
/// like startup (rpc-mode.md, user decision 2026-12-11, QA r142 F1).
#[test]
fn rpc_reload_returns_and_prints_resource_diagnostics() {
    let fixture = Fixture::new();
    let template = Path::new(&fixture.rust_agent).join("prompts/greet.md");
    std::fs::create_dir_all(template.parent().unwrap()).unwrap();
    std::fs::write(&template, "---\ndescription: greet\n---\nHi\n").unwrap();
    let mut process = resource_discovery_process(&fixture, &["--mode", "rpc"]);
    let clean = rpc(&mut process, json!({"id":"clean","type":"reload"}));
    assert_eq!(clean["data"], json!({"diagnostics": []}), "{clean}");
    std::fs::write(&template, "---\ndescription: [broken\n---\nX\n").unwrap();
    let broken = rpc(&mut process, json!({"id":"broken","type":"reload"}));
    let message =
        "did not find expected ',' or ']' at line 2 column 1, while parsing a flow sequence at line 1 column 14";
    let path = template.display().to_string();
    assert_eq!(
        broken["data"],
        json!({"diagnostics": [{"type":"warning","message":message,"path":path}]}),
        "{broken}"
    );
    let (_, code, stderr) = process.finish();
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stderr, format!("Warning: {message}: {path}\n"));
}

#[test]
fn print_warns_for_non_utf8_names_in_global_prompt_and_skill_dirs() {
    let fixture = Fixture::new();
    let agent = Path::new(&fixture.rust_agent);
    write_non_utf8_resources(&agent.join("prompts"), &agent.join("skills"));
    let (stdout, code, stderr) = resource_discovery_process(&fixture, &["-p"]).finish();
    assert_eq!((stdout, code), (vec![], 0), "{stderr}");
    let agent = &fixture.rust_agent;
    assert_eq!(
        stderr,
        format!(
            "{NON_UTF8_WARNING}: {agent}/skills/sk\u{fffd}ill\n{NON_UTF8_WARNING}: {agent}/prompts/bad\u{fffd}name.md\n"
        )
    );
}

#[test]
fn print_warns_for_non_utf8_names_in_cli_prompt_and_skill_dirs() {
    let fixture = Fixture::new();
    let cwd = Path::new(&fixture.cwd);
    write_non_utf8_resources(&cwd.join("cli-prompts"), &cwd.join("cli-skills"));
    let args = ["-p", "--skill", "./cli-skills", "--prompt-template", "./cli-prompts"];
    let (stdout, code, stderr) = resource_discovery_process(&fixture, &args).finish();
    assert_eq!((stdout, code), (vec![], 0), "{stderr}");
    let cwd = &fixture.cwd;
    assert_eq!(
        stderr,
        format!(
            "{NON_UTF8_WARNING}: {cwd}/cli-skills/sk\u{fffd}ill\n{NON_UTF8_WARNING}: {cwd}/cli-prompts/bad\u{fffd}name.md\n"
        )
    );
}

#[test]
fn print_warns_for_missing_settings_skill_and_prompt_paths_like_cli_paths() {
    let fixture = Fixture::new();
    let missing_skill = format!("{}/nope-skill", fixture.rust_agent);
    let missing_prompt = format!("{}/nope-prompt", fixture.cwd);
    let cli = resource_discovery_process(
        &fixture,
        &["-p", "--skill", &missing_skill, "--prompt-template", &missing_prompt],
    )
    .finish();
    std::fs::write(
        Path::new(&fixture.rust_agent).join("settings.json"),
        json!({"skills": ["./nope-skill"], "prompts": [missing_prompt]}).to_string(),
    )
    .unwrap();
    let settings = resource_discovery_process(&fixture, &["-p"]).finish();
    let expected = format!(
        "Warning: skill path does not exist: {missing_skill}\nWarning: Prompt template path does not exist: {missing_prompt}\n"
    );
    assert_eq!(cli, (vec![], 0, expected.clone()));
    assert_eq!(settings, (vec![], 0, expected));
}
