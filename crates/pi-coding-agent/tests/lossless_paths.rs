use pi_coding_agent::utils::paths::{PathInputOptions, is_local_path, normalize_path};
use pi_js_compat::js_json::JsString;

#[test]
fn local_path_detection_trims_js_whitespace_and_matches_only_ascii_schemes() {
    for scheme in ["NPM:", "gIt:", "GitHub:", "HTTP:", "hTtPs:", "SsH:"] {
        let source = JsString::from("\u{feff}\u{2007}\t") + scheme + JsString::from_utf16(vec![0xd800]);
        assert!(!is_local_path(&source), "{source:?}");
    }
    for source in [
        "",
        "\u{feff}\u{3000}",
        "npm",
        "https",
        "httpsx:",
        "file:///tmp/example",
        "@http:",
        "\u{0085}http:",
        "\u{180e}git:",
        "http\u{2000}:",
        "ſsh:",
    ] {
        assert!(is_local_path(source), "{source:?}");
    }
    let raw_prefix = JsString::from_utf16(vec![0xd800]) + "npm:";
    assert!(is_local_path(raw_prefix));
}

#[test]
fn lexical_path_options_preserve_order_and_unmatched_units() {
    let raw = JsString::from_utf16(vec![0xd800, b'/' as u16, 0xdfff]);
    let options = PathInputOptions {
        trim: true,
        normalize_unicode_spaces: true,
        strip_at_prefix: true,
        home_dir: Some(JsString::from("/home/") + &raw),
        ..Default::default()
    };
    let cases = [
        (raw.clone(), raw.clone()),
        ("\u{feff}\t\u{3000}".into(), JsString::default()),
        ("  @  ".into(), JsString::default()),
        ("  @@name  ".into(), "@name".into()),
        ("\u{feff}@\u{00a0}name\u{3000}".into(), " name".into()),
        (JsString::from("\u{2000}@") + &raw + "\u{202f}", raw.clone()),
        (" @~/child ".into(), JsString::from("/home/") + &raw + "/child"),
        (" @~ ".into(), options.home_dir.clone().unwrap()),
        (" @file:///tmp/a%20b ".into(), "/tmp/a b".into()),
    ];
    for (input, expected) in cases {
        assert_eq!(normalize_path(&input, &options).unwrap(), expected, "{input:?}");
    }

    let unicode_spaces = "\u{00a0}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{202f}\u{205f}\u{3000}";
    let untouched = "\u{1680}\u{2028}\u{2029}\u{feff}\u{0085}\u{180e}\t";
    let input = JsString::from("@") + unicode_spaces + untouched + &raw;
    let expected = JsString::from(" ".repeat(15)) + untouched + &raw;
    let no_trim = PathInputOptions {
        trim: false,
        ..options.clone()
    };
    assert_eq!(normalize_path(&input, &no_trim).unwrap(), expected);
    assert_eq!(normalize_path("\u{00a0}@name", &no_trim).unwrap(), " @name");
    let disabled = PathInputOptions {
        expand_tilde: Some(false),
        ..Default::default()
    };
    assert_eq!(normalize_path(&input, &disabled).unwrap(), input);
    assert_eq!(normalize_path("@~", &disabled).unwrap(), "@~");
    let no_expand = PathInputOptions {
        expand_tilde: Some(false),
        ..options
    };
    assert_eq!(normalize_path(" @~/child ", &no_expand).unwrap(), "~/child");
}
