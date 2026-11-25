use pi_coding_agent::core::prompt_templates::{
    PromptTemplate, expand_prompt_template, parse_command_args, substitute_args,
};
use pi_js_compat::js_json::JsString;

fn template(name: &str, content: &str) -> PromptTemplate {
    PromptTemplate {
        name: name.to_owned().into(),
        description: "test".to_owned().into(),
        argument_hint: None,
        content: content.to_owned().into(),
        source_info: pi_coding_agent::core::source_info::create_synthetic_source_info(
            &format!("/tmp/{name}.md").into(),
            &pi_coding_agent::core::source_info::SyntheticSourceInfoOptions {
                source: "local".to_owned().into(),
                scope: None,
                origin: None,
                base_dir: None,
            },
        ),
        file_path: format!("/tmp/{name}.md").into(),
    }
}

#[test]
fn parses_quotes_empty_arguments_and_unclosed_quotes() {
    assert_eq!(parse_command_args("a b c"), vec!["a", "b", "c"]);
    assert_eq!(parse_command_args("\"first arg\" second"), vec!["first arg", "second"]);
    assert_eq!(parse_command_args("'first arg' second"), vec!["first arg", "second"]);
    assert_eq!(parse_command_args("\"\" \" \""), vec!["", " "]);
    assert_eq!(parse_command_args("a\n\n\tb  c"), vec!["a", "b", "c"]);
    assert_eq!(
        parse_command_args("why doesn't the user's cache work"),
        vec!["why", "doesn't", "the", "user's", "cache", "work"]
    );
    assert_eq!(parse_command_args(r#""quoted \"text\"""#), vec!["quoted \"text\""]);
    assert_eq!(parse_command_args(r#"'it\'s here' next"#), vec!["it's here", "next"]);
    assert_eq!(
        parse_command_args(r#""C:\dir\file" '\\server\share'"#),
        vec![r#"C:\dir\file"#, r#"\\server\share"#]
    );
    assert_eq!(parse_command_args(r#""it's" 'a\"b'"#), vec!["it's", r#"a\"b"#]);
    assert_eq!(parse_command_args(r#"say \"hi"#), vec!["say", r#"\"hi"#]);
    assert_eq!(parse_command_args(r#"'tis the season"#), vec!["'tis", "the", "season"]);
    assert_eq!(
        parse_command_args(r#"say "hello world"#),
        vec!["say", "\"hello", "world"]
    );
    assert_eq!(parse_command_args("a '"), vec!["a", "'"]);
    assert_eq!(parse_command_args(r#""abc\""#), vec![r#""abc\""#]);
    assert_eq!(parse_command_args(r#""it's" 'x"#), vec!["it's", "'x"]);
    assert_eq!(parse_command_args(""), Vec::<String>::new());
}

#[test]
fn substitutes_defaults_for_all_arguments() {
    let content = JsString::from("${@:-default}\n${ARGUMENTS:-default}");
    assert_eq!(substitute_args(&content, &[]), "default\ndefault");
    let args = ["This", "would", "be", "the", "arguments"].map(JsString::from);
    assert_eq!(
        substitute_args(&content, &args),
        "This would be the arguments\nThis would be the arguments"
    );
    let quoted_empty = parse_command_args(r#""" beta"#);
    assert_eq!(
        substitute_args(&JsString::from("${1:-none} $2"), &quoted_empty),
        "none beta"
    );
}

#[test]
fn substitutes_positional_wildcards_and_slices() {
    let args = ["cmd", "arg1", "arg2", "arg3"].map(JsString::from);
    assert_eq!(
        substitute_args(&JsString::from("$1: ${@:2}"), &args),
        "cmd: arg1 arg2 arg3"
    );
    assert_eq!(substitute_args(&JsString::from("${@:2:2}"), &args), "arg1 arg2");
    assert_eq!(substitute_args(&JsString::from("${@:0}"), &args), "cmd arg1 arg2 arg3");
    assert_eq!(substitute_args(&JsString::from("${3:-fallback}"), &args), "arg2");
    assert_eq!(substitute_args(&JsString::from("${9:-fallback}"), &args), "fallback");
    assert_eq!(
        substitute_args(&JsString::from("$1.5"), &["a".to_owned().into()]),
        "a.5"
    );
}

#[test]
fn expands_matching_templates_and_leaves_others_untouched() {
    let templates = vec![template("arg-test", "- arg1: $1\n- rest: ${@:2}")];

    assert_eq!(
        expand_prompt_template("/arg-test label-2\n\nHere is some description #2.", &templates),
        "- arg1: label-2\n- rest: Here is some description #2."
    );
    assert_eq!(
        expand_prompt_template("/arg-test\nlabel-2", &templates),
        "- arg1: label-2\n- rest: "
    );
    assert_eq!(expand_prompt_template("/missing arg", &templates), "/missing arg");
    assert_eq!(expand_prompt_template("plain text", &templates), "plain text");
}

#[test]
fn keeps_trailing_whitespace_inside_unclosed_quoted_argument() {
    // Frozen prompt-templates.ts:275-280 passes the captured tail untrimmed.
    let templates = vec![template("greet", "[$1]")];
    assert_eq!(expand_prompt_template("/greet \"hello ", &templates), "[hello ]");
    assert_eq!(expand_prompt_template("/greet   world", &templates), "[world]");
}
