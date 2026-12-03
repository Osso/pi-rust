use pi_coding_agent::core::prompt_templates::{
    LoadPromptTemplatesOptions, PromptTemplate, expand_prompt_template, load_prompt_templates, parse_command_args,
    substitute_args,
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
fn expands_odd_and_even_backslash_runs_before_double_quotes() {
    let templates = [template("parity", "$1|$2|$3")];
    assert_eq!(
        expand_prompt_template(r#"/parity "🎉\\" "é\\\" 終" tail"#, &templates),
        r#"🎉\|é\" 終|tail"#
    );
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
fn distinguishes_empty_arguments_from_supplied_spaces() {
    let content = "${1:-first}|${@:-all}|${ARGUMENTS:-all}|$@|$ARGUMENTS|${@:1}|$*|${*:-all}".into();
    for (args, expected) in [
        (vec![], "first|all|all||||$*|${*:-all}"),
        (vec![""], "first|all|all||||$*|${*:-all}"),
        (vec!["", ""], "first|all|all| | | |$*|${*:-all}"),
        (vec![" "], " | | | | | |$*|${*:-all}"),
        (
            vec!["", "a", "", "b", ""],
            "first| a  b | a  b | a  b | a  b | a  b |$*|${*:-all}",
        ),
    ] {
        let values: Vec<_> = args.iter().copied().map(JsString::from).collect();
        assert_eq!(substitute_args(&content, &values), expected, "args: {args:?}");
    }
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
fn discovers_templates_with_filename_warnings_in_input_order() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("parent with spaces");
    std::fs::create_dir(&dir).unwrap();
    for name in [
        ".md",
        "good-name.md",
        "tab\tname.md",
        "two\u{a0}words.md",
        "z bad.md",
        "not markdown.txt",
    ] {
        std::fs::write(dir.join(name), "Valid content.").unwrap();
    }
    std::fs::write(dir.join("a bad.md"), "---\ndescription: Broken: colon\n---\nBody").unwrap();

    let files = [
        "z bad.md",
        "two\u{a0}words.md",
        "good-name.md",
        "not markdown.txt",
        "a bad.md",
    ];
    for (paths, names, warnings) in [
        (
            vec![dir.clone()],
            vec![".md", "good-name", "tab\tname", "two\u{a0}words"],
            ["a bad.md", "z bad.md"],
        ),
        (
            files.map(|file| dir.join(file)).to_vec(),
            vec!["two\u{a0}words", "good-name"],
            ["z bad.md", "a bad.md"],
        ),
    ] {
        let result = load_prompt_templates(&LoadPromptTemplatesOptions {
            cwd: root.path().to_str().unwrap().into(),
            agent_dir: root.path().to_str().unwrap().into(),
            prompt_paths: paths.iter().map(|path| path.to_str().unwrap().into()).collect(),
            include_defaults: false,
        })
        .unwrap();
        let expected = warnings.map(|file| {
            serde_json::json!({
                "type": "warning",
                "message": "Prompt template filenames must not contain spaces.",
                "path": dir.join(file),
            })
        });
        assert_eq!(serde_json::json!(result.diagnostics), serde_json::json!(expected));
        assert_eq!(result.templates.into_iter().map(|t| t.name).collect::<Vec<_>>(), names);
    }
}

#[test]
fn expands_programmatic_template_without_checking_its_filename() {
    let mut supplied = template("two words", "Expanded.");
    supplied.name = "alias".into();
    assert_eq!(expand_prompt_template("/alias", &[supplied]), "Expanded.");
}

#[test]
fn treats_unclosed_quotes_as_literal_arguments() {
    let templates = vec![template("greet", "[$1]")];
    assert_eq!(expand_prompt_template("/greet \"hello ", &templates), "[\"hello]");
    assert_eq!(expand_prompt_template("/greet   world", &templates), "[world]");
}
