use pi_js_compat::js_json::JsString;
use std::collections::HashMap;
use std::sync::Arc;

use pi_coding_agent::utils::syntax_highlight::{
    HighlightOptions, HighlightTheme, highlight, highlight_html, render_highlighted_html, supports_language,
};

fn theme(pairs: &[(&str, &str)]) -> HighlightTheme {
    pairs
        .iter()
        .map(|(scope, label)| {
            let label = (*label).to_owned();
            (
                (*scope).to_owned(),
                Arc::new(move |text: &JsString| JsString::from(format!("[{label}:")) + text + "]") as _,
            )
        })
        .collect::<HashMap<_, _>>()
}

#[test]
fn renders_highlighted_spans_with_the_provided_theme() {
    let rendered = render_highlighted_html(
        &"<span class=\"hljs-keyword\">const</span> value".into(),
        &theme(&[("keyword", "keyword")]),
    );
    assert_eq!(rendered, "[keyword:const] value");
}

#[test]
fn decodes_html_entities_emitted_by_highlight_js() {
    let rendered = render_highlighted_html(
        &"&lt;tag attr=&quot;value&quot;&gt;&amp;#x41;&#65;&lt;/tag&gt;".into(),
        &theme(&[]),
    );
    assert_eq!(rendered, "<tag attr=\"value\">&#x41;A</tag>");
}

#[test]
fn inherits_parent_formatting_for_unmapped_nested_scopes() {
    let interpolation = format!("${}{{x}}", "");
    let html = format!("<span class=\"hljs-string\">a<span class=\"hljs-subst\">{interpolation}</span>b</span>");
    let rendered = render_highlighted_html(&html.into(), &theme(&[("string", "string")]));
    assert_eq!(rendered, format!("[string:a][string:{interpolation}][string:b]"));
}

#[test]
fn keeps_parent_formatting_across_unscoped_nested_spans() {
    let rendered = render_highlighted_html(
        &"<span class=\"hljs-string\">a<span class=\"language-xml\">b</span>c</span>".into(),
        &theme(&[("string", "string")]),
    );
    assert_eq!(rendered, "[string:a][string:b][string:c]");
}

#[test]
fn span_lookup_prefers_exact_then_dot_then_dash_and_restores_the_parent() {
    let theme = theme(&[
        ("a-b.c", "exact"),
        ("a-b", "dot"),
        ("a", "dash"),
        ("constructor", "own"),
    ]);
    let html = "<span class='hljs-a-b.c'>1<span class='hljs-a-b.other'>2<span class='hljs-a-z.other'>3</span>4</span>5</span><span class='hljs-constructor'>6</span>";
    assert_eq!(
        render_highlighted_html(&html.into(), &theme),
        "[exact:1][dot:2][dash:3][dot:4][exact:5][own:6]"
    );
}

#[test]
fn applies_theme_formatters_to_each_line_of_multiline_tokens() {
    let html = "<span class=\"hljs-comment\">line one\n\nline two</span>";
    assert_eq!(
        render_highlighted_html(&html.into(), &theme(&[("comment", "comment")])),
        "[comment:line one]\n\n[comment:line two]"
    );
}

#[test]
fn highlights_registered_languages_and_reports_the_rest_as_unavailable() {
    assert!(supports_language(&"rust".into()));
    assert!(supports_language(&"rs".into()));
    assert!(!supports_language(&"not-a-language".into()));
    assert!(supports_language(&"typescript".into()));

    let rendered = highlight(
        &"fn main() {}".into(),
        &HighlightOptions {
            language: Some("rust".into()),
            ignore_illegals: Some(true),
            theme: theme(&[("keyword", "keyword"), ("title", "title")]),
            ..HighlightOptions::default()
        },
    )
    .unwrap();
    assert!(rendered.contains("[keyword:fn]"), "{rendered:?}");
    assert!(rendered.contains("[title:main]"), "{rendered:?}");
}

#[test]
fn unregistered_languages_return_the_frozen_error() {
    let rendered = highlight(
        &"<const> & \"x\"".into(),
        &HighlightOptions {
            language: Some("not-a-language".into()),
            ignore_illegals: Some(true),
            theme: theme(&[("default", "def")]),
            ..HighlightOptions::default()
        },
    );
    assert_eq!(rendered.unwrap_err().message, "Unknown language: \"not-a-language\"");
}

#[test]
fn raw_html_preserves_utf16_around_adjacent_escaped_characters() {
    let prefix = JsString::from("left ") + JsString::from_utf16(vec![0xd800]);
    let suffix = JsString::from_utf16(vec![0xdc00]) + " right";
    let code = prefix.clone() + "&<>\"'&lt;" + &suffix;
    let expected = prefix + "&amp;&lt;&gt;&quot;&#x27;&amp;lt;" + suffix;
    // Explicit plaintext uses the token emitter; an empty subset selects the plain auto result.
    for language in [Some("plaintext".into()), None] {
        let options = HighlightOptions {
            language,
            language_subset: Some(vec![]),
            ..Default::default()
        };
        assert_eq!(highlight_html(&code, &options).unwrap(), expected);
    }
}

#[test]
fn escapes_plain_text_without_a_language() {
    let rendered = highlight(
        &"<script>&".into(),
        &HighlightOptions {
            language: None,
            language_subset: Some(vec!["plaintext".into()]),
            theme: theme(&[]),
            ..HighlightOptions::default()
        },
    )
    .unwrap();
    // `renderHighlightedHtml` decodes the entities highlight.js emitted.
    assert_eq!(rendered, "<script>&");
}

#[test]
fn renders_json_keywords_strings_and_numbers() {
    let rendered = highlight(
        &"{\"key\": true, \"n\": 1}".into(),
        &HighlightOptions {
            language: Some("json".into()),
            ignore_illegals: Some(true),
            theme: theme(&[("attr", "attr"), ("literal", "literal"), ("number", "number")]),
            ..HighlightOptions::default()
        },
    )
    .unwrap();
    assert_eq!(rendered, "{[attr:\"key\"]: [literal:true], [attr:\"n\"]: [number:1]}");
}

#[test]
fn all_189_named_grammars_preserve_multiconstruct_source() {
    const NAMES: &str = "1c abnf accesslog actionscript ada angelscript apache applescript arcade arduino armasm xml asciidoc aspectj autohotkey autoit avrasm awk axapta bash basic bnf brainfuck c-like c cal capnproto ceylon clean clojure clojure-repl cmake coffeescript coq cos cpp crmsh crystal csharp csp css d markdown dart delphi diff django dns dockerfile dos dsconfig dts dust ebnf elixir elm ruby erb erlang-repl erlang excel fix flix fortran fsharp gams gauss gcode gherkin glsl gml go golo gradle groovy haml handlebars haskell haxe hsp htmlbars http hy inform7 ini irpf90 isbl java javascript jboss-cli json julia julia-repl kotlin lasso latex ldif leaf less lisp livecodeserver livescript llvm lsl lua makefile matlab maxima mel mercury mipsasm mizar perl mojolicious monkey moonscript n1ql nginx nim nix node-repl nsis objectivec ocaml openscad oxygene parser3 pf pgsql php php-template plaintext pony powershell processing profile prolog properties protobuf puppet purebasic python python-repl q qml reasonml rib roboconf routeros rsl ruleslanguage rust sas scala scheme scilab scss shell smali smalltalk sml sqf sql_more sql stan stata step21 stylus subunit swift taggerscript yaml tap tcl thrift tp twig typescript vala vbnet vbscript vbscript-html verilog vhdl vim x86asm xl xquery zephir";
    const SOURCE: &str = "/* comment */\nlet value = 42; // comment\n<p>text &amp; more</p>\n";
    assert_eq!(NAMES.split_whitespace().count(), 189);
    for language in NAMES.split_whitespace() {
        assert!(
            supports_language(&language.into()),
            "missing registered language: {language}"
        );
        let result = highlight(
            &SOURCE.into(),
            &HighlightOptions {
                language: Some(language.into()),
                ignore_illegals: Some(true),
                theme: theme(&[]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(result, SOURCE, "source bytes for {language}");
    }
}

// Distinct markers stand in for theme colors so the complete formatter output is inspectable.
fn assert_themed_language(canonical: &str, aliases: &[&str], source: &str, expected: &str) {
    let theme = theme(&[
        ("keyword", "kw"),
        ("string", "str"),
        ("number", "num"),
        ("comment", "com"),
        ("literal", "lit"),
        ("attr", "attr"),
        ("name", "name"),
        ("attribute", "property"),
        ("selector-tag", "selector"),
        ("section", "section"),
        ("strong", "strong"),
        ("code", "code"),
        ("meta", "meta"),
        ("addition", "add"),
        ("deletion", "del"),
    ]);
    let render = |language: &str| {
        highlight(
            &source.into(),
            &HighlightOptions {
                language: Some(language.into()),
                ignore_illegals: Some(true),
                theme: theme.clone(),
                ..Default::default()
            },
        )
        .unwrap()
    };
    let canonical_output = render(canonical);
    assert_eq!(canonical_output, expected, "theme for {canonical}");
    for alias in aliases {
        assert_eq!(render(alias), canonical_output, "{alias} must match {canonical}");
    }
}

#[test]
fn typescript_themed_output_and_aliases() {
    assert_themed_language(
        "typescript",
        &["ts", "tsx"],
        "type Label = 'sample'; const count = 42; // remark",
        "[kw:type] Label = [str:'sample']; [kw:const] count = [num:42]; [com:// remark]",
    );
    assert_themed_language(
        "typescript",
        &["ts", "tsx"],
        "const element = <p>sample</p>;",
        "[kw:const] element = <[name:p]>sample</[name:p]>;",
    );
}

#[test]
fn go_themed_output_and_aliases() {
    assert_themed_language(
        "go",
        &["golang"],
        "const text = \"sample\"; const count = 42; // remark",
        "[kw:const] text = [str:\"sample\"]; [kw:const] count = [num:42]; [com:// remark]",
    );
}

#[test]
fn c_themed_output_and_aliases() {
    assert_themed_language(
        "c",
        &["h"],
        "const char *text = \"sample\"; int count = 42; // remark",
        "[kw:const] [kw:char] *text = [str:\"sample\"]; [kw:int] count = [num:42]; [com:// remark]",
    );
}

#[test]
fn cpp_themed_output_and_aliases() {
    assert_themed_language(
        "cpp",
        &["cc", "c++", "h++", "hpp", "hh", "hxx", "cxx"],
        "auto text = \"sample\"; auto count = 42; // remark",
        "[kw:auto] text = [str:\"sample\"]; [kw:auto] count = [num:42]; [com:// remark]",
    );
}

#[test]
fn java_themed_output_and_aliases() {
    assert_themed_language(
        "java",
        &["jsp"],
        "String text = \"sample\"; int count = 42; // remark",
        "String text = [str:\"sample\"]; [kw:int] count = [num:42]; [com:// remark]",
    );
}

#[test]
fn json_themed_string_value_and_comment() {
    assert_themed_language(
        "json",
        &[],
        "{\"name\": \"sample\", \"count\": 42, \"ready\": false} // remark",
        "{[attr:\"name\"]: [str:\"sample\"], [attr:\"count\"]: [num:42], [attr:\"ready\"]: [lit:false]} [com:// remark]",
    );
}

#[test]
fn yaml_themed_output_and_aliases() {
    assert_themed_language(
        "yaml",
        &["yml"],
        "name: \"sample\"\ncount: 42\nready: true\n# remark",
        "[attr:name:] [str:\"sample\"]\n[attr:count:] [num:42]\n[attr:ready:] [lit:true]\n[com:# remark]",
    );
}

#[test]
fn ini_and_toml_themed_output() {
    assert_themed_language(
        "ini",
        &["toml"],
        "[settings]\nname = \"sample\"\ncount = 42\nready = true\n# remark",
        "[section:[settings]]\n[attr:name] = [str:\"sample\"]\n[attr:count] = [num:42]\n[attr:ready] = [lit:true]\n[com:# remark]",
    );
}

#[test]
fn bash_themed_output_and_aliases() {
    // The Bash grammar colors numbers within arithmetic expansion, not ordinary arguments.
    assert_themed_language(
        "bash",
        &["sh", "zsh"],
        "if true; then echo \"sample\" $((42)); fi # remark",
        "[kw:if] [lit:true]; [kw:then] echo [str:\"sample\"] $(([num:42])); [kw:fi] [com:# remark]",
    );
}

#[test]
fn sql_themed_output() {
    assert_themed_language(
        "sql",
        &[],
        "SELECT 'sample', 42; -- remark",
        "[kw:SELECT] [str:'sample'], [num:42]; [com:-- remark]",
    );
}

#[test]
fn xml_themed_output_and_aliases() {
    assert_themed_language(
        "xml",
        &[
            "html", "xhtml", "rss", "atom", "xjb", "xsd", "xsl", "plist", "wsf", "svg",
        ],
        "<p id=\"sample\">42</p><!-- remark -->",
        "<[name:p] [attr:id]=[str:\"sample\"]>42</[name:p]>[com:<!-- remark -->]",
    );
}

#[test]
fn css_themed_output() {
    assert_themed_language(
        "css",
        &[],
        "p { width: 42px; content: \"sample\"; } /* remark */",
        "[selector:p] { [property:width]: [num:42px]; [property:content]: [str:\"sample\"]; } [com:/* remark */]",
    );
}

#[test]
fn markdown_themed_output_and_aliases() {
    assert_themed_language(
        "markdown",
        &["md", "mkdown", "mkd"],
        "# Heading\n\n**strong** and `code`",
        "[section:# Heading]\n\n[strong:**strong**] and [code:`code`]",
    );
}

#[test]
fn diff_themed_output_and_aliases() {
    assert_themed_language(
        "diff",
        &["patch"],
        "--- a/file\n+++ b/file\n@@ -1,1 +1,1 @@\n-old\n+new",
        "[com:--- a/file]\n[com:+++ b/file]\n[meta:@@ -1,1 +1,1 @@]\n[del:-old]\n[add:+new]",
    );
}

#[test]
fn ruby_themed_output_and_aliases() {
    assert_themed_language(
        "ruby",
        &["rb", "gemspec", "podspec", "thor", "irb"],
        "return 'sample', 42 # remark",
        "[kw:return] [str:'sample'], [num:42] [com:# remark]",
    );
}

#[test]
fn php_themed_output_and_aliases() {
    assert_themed_language(
        "php",
        &["php3", "php4", "php5", "php6", "php7", "php8"],
        "echo 'sample', 42; // remark",
        "[kw:echo] [str:'sample'], [num:42]; [com:// remark]",
    );
}

#[test]
fn rust_themed_output_and_aliases() {
    assert_themed_language(
        "rust",
        &["rs"],
        "let text = \"sample\"; let count = 42; // remark",
        "[kw:let] text = [str:\"sample\"]; [kw:let] count = [num:42]; [com:// remark]",
    );
}

#[test]
fn python_themed_output_and_aliases() {
    assert_themed_language(
        "python",
        &["py", "gyp", "ipython"],
        "return 'sample', 42 # remark",
        "[kw:return] [str:'sample'], [num:42] [com:# remark]",
    );
}

#[test]
fn javascript_themed_output_and_aliases() {
    assert_themed_language(
        "javascript",
        &["js", "jsx", "mjs", "cjs"],
        "let text = \"sample\"; let count = 42; // remark",
        "[kw:let] text = [str:\"sample\"]; [kw:let] count = [num:42]; [com:// remark]",
    );
}

#[test]
fn named_aliases_apply_literal_themed_tokens() {
    let cases = [
        ("rs", "fn main() {}", "[kw:fn] [title:main]() {}"),
        ("py", "return 42", "[kw:return] [num:42]"),
        ("js", "const value = true;", "[kw:const] value = [lit:true];"),
    ];
    for (language, code, expected) in cases {
        let result = highlight(
            &code.into(),
            &HighlightOptions {
                language: Some(language.into()),
                ignore_illegals: Some(true),
                theme: theme(&[
                    ("keyword", "kw"),
                    ("title", "title"),
                    ("number", "num"),
                    ("literal", "lit"),
                ]),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(result, expected, "theme for {language}");
    }
}
