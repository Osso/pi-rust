use pi_js_compat::node_tty::should_colorize;
use std::collections::BTreeMap;

fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: BTreeMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |name| map.get(name).cloned()
}

#[test]
fn console_log_colors_respect_environment_and_stdout_terminal_status() {
    let cases = [
        (false, [].as_slice(), false),
        (false, &[("TERM", "xterm-256color")], false),
        (false, &[("FORCE_COLOR", "1")], true),
        (false, &[("FORCE_COLOR", "0")], false),
        (true, &[("TERM", "xterm-256color")], true),
        (true, &[("TERM", "dumb")], false),
        (true, &[("TERM", "xterm"), ("NO_COLOR", "1")], false),
        (true, &[("TERM", "xterm"), ("FORCE_COLOR", "0")], false),
        (true, &[], false),
    ];
    for (terminal, pairs, expected) in cases {
        assert_eq!(
            should_colorize(terminal, &lookup(pairs)),
            expected,
            "terminal={terminal} {pairs:?}"
        );
    }
}
