use pi_js_compat::node_tty::should_colorize;
use std::collections::BTreeMap;
use std::process::{Command, Stdio};

fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: BTreeMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |name| map.get(name).cloned()
}

/// The real Node console decides colors from its stdout; compare with a pipe and a pty.
#[test]
fn console_log_colors_follow_node_for_pipe_and_terminal_stdout() {
    let cases: Vec<(bool, Vec<(&str, &str)>)> = vec![
        (false, vec![]),
        (false, vec![("TERM", "xterm-256color")]),
        (false, vec![("FORCE_COLOR", "1")]),
        (false, vec![("FORCE_COLOR", "0")]),
        (true, vec![("TERM", "xterm-256color")]),
        (true, vec![("TERM", "dumb")]),
        (true, vec![("TERM", "xterm"), ("NO_COLOR", "1")]),
        (true, vec![("TERM", "xterm"), ("FORCE_COLOR", "0")]),
        (true, vec![]),
    ];
    for (terminal, pairs) in cases {
        let output = node_console_output(terminal, &pairs);
        assert_eq!(
            output.contains("\u{1b}[32m'a'\u{1b}[39m"),
            should_colorize(terminal, &lookup(&pairs)),
            "terminal={terminal} {pairs:?}: {output:?}"
        );
    }
}

fn node_console_output(terminal: bool, pairs: &[(&str, &str)]) -> String {
    let node = which_node();
    let mut command = Command::new(node);
    command
        .args(["-e", "console.log(['a'])"])
        .env_clear()
        .envs(pairs.iter().copied())
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    if !terminal {
        let output = command.output().unwrap();
        assert!(output.status.success());
        return String::from_utf8(output.stdout).unwrap();
    }
    let pty = nix::pty::openpty(None, None).unwrap();
    command.stdout(Stdio::from(pty.slave));
    let mut child = command.spawn().unwrap();
    drop(command);
    assert!(child.wait().unwrap().success());
    let mut master = std::fs::File::from(pty.master);
    let mut bytes = vec![0; 4096];
    let read = std::io::Read::read(&mut master, &mut bytes).unwrap();
    String::from_utf8_lossy(&bytes[..read]).into_owned()
}

fn which_node() -> std::path::PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|directory| directory.join("node"))
        .find(|candidate| candidate.is_file())
        .expect("node on PATH")
}
