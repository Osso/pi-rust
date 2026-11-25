use pi_coding_agent::core::slash_commands::{builtin_slash_commands, normalize_builtin_slash_command_separator};
use pi_js_compat::js_json::JsString;

#[test]
fn builtin_commands_keep_source_order_without_argument_hints() {
    let commands = builtin_slash_commands();
    let names: Vec<&str> = commands.iter().map(|command| command.name).collect();

    assert_eq!(names.first(), Some(&"settings"));
    assert_eq!(names.last(), Some(&"quit"));
    assert_eq!(names.len(), 28);

    let model = commands.iter().find(|command| command.name == "model").unwrap();
    assert_eq!(model.argument_hint, None);
    let login = commands.iter().find(|command| command.name == "login").unwrap();
    assert_eq!(login.argument_hint, None);
    let settings = commands.iter().find(|command| command.name == "settings").unwrap();
    assert_eq!(settings.argument_hint, None);
    let reload = commands.iter().find(|command| command.name == "reload").unwrap();
    assert_eq!(
        reload.description,
        "Reload keybindings, extensions, skills, prompts, themes, and context files"
    );
}

#[test]
fn quit_uses_the_package_app_name() {
    let commands = builtin_slash_commands();
    let quit = commands.iter().find(|command| command.name == "quit").unwrap();

    assert_eq!(quit.description, "Quit pi");
}

#[test]
fn builtin_separator_normalization_matches_frozen_whitespace_and_name_rules() {
    for (input, expected) in [
        ("/name\nRelease notes", "/name Release notes"),
        (
            "/compact\nKeep decisions\nDrop logs",
            "/compact Keep decisions\nDrop logs",
        ),
        ("/name\tRelease notes", "/name Release notes"),
        ("/name\u{feff}Release notes", "/name Release notes"),
        ("/example\targs", "/example\targs"),
        ("/tmp/report.txt\nexplain this", "/tmp/report.txt\nexplain this"),
        ("/name", "/name"),
    ] {
        assert_eq!(
            normalize_builtin_slash_command_separator(&JsString::from(input)),
            JsString::from(expected),
            "input {input:?}"
        );
    }
}
