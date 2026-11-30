use pi_coding_agent::utils::terminal_current_directory::{
    file_url_hostname, format_terminal_current_directory_sequence,
};
use pi_js_compat::js_json::JsString;

fn hostname() -> String {
    pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str())
        .to_utf8()
        .unwrap()
}

#[test]
fn formats_an_osc_7_file_uri_with_local_hostname() {
    assert_eq!(
        format_terminal_current_directory_sequence(&"/syncthing/Sync/Projects/wow/wow-ui-sim".into())
            .unwrap()
            .to_utf8()
            .unwrap(),
        format!(
            "\x1b]7;file://{}/syncthing/Sync/Projects/wow/wow-ui-sim\x1b\\",
            hostname()
        )
    );
}

#[test]
fn percent_encodes_characters_invalid_in_file_uris() {
    assert_eq!(
        format_terminal_current_directory_sequence(&"/tmp/project with spaces/#branch".into())
            .unwrap()
            .to_utf8()
            .unwrap(),
        format!(
            "\x1b]7;file://{}/tmp/project%20with%20spaces/%23branch\x1b\\",
            hostname()
        )
    );
}

#[test]
fn percent_encodes_non_ascii_and_percent_signs() {
    assert_eq!(
        format_terminal_current_directory_sequence(&"/tmp/caf\u{e9} 100%/x~y".into())
            .unwrap()
            .to_utf8()
            .unwrap(),
        format!("\x1b]7;file://{}/tmp/caf%C3%A9%20100%25/x%7Ey\x1b\\", hostname())
    );
}

#[test]
fn keeps_file_uri_punctuation_and_normalizes_dot_segments() {
    assert_eq!(
        format_terminal_current_directory_sequence(&"/tmp/a/../b:@!$&'()*+,;=".into())
            .unwrap()
            .to_utf8()
            .unwrap(),
        format!("\x1b]7;file://{}/tmp/b:@!$&'()*+,;=\x1b\\", hostname())
    );
}

#[test]
fn encodes_lone_surrogates_in_the_cwd_as_replacement_character_bytes() {
    let cwd = JsString::from("/tmp/") + JsString::from_utf16(vec![0xd800]) + "/x";
    assert_eq!(
        format_terminal_current_directory_sequence(&cwd)
            .unwrap()
            .to_utf8()
            .unwrap(),
        format!("\x1b]7;file://{}/tmp/%EF%BF%BD/x\x1b\\", hostname())
    );
}

/// Node `pathToFileURL(cwd)` then `url.hostname = os.hostname()` (values from Node 26).
#[test]
fn hostname_is_normalized_like_the_url_hostname_setter() {
    assert_eq!(file_url_hostname("localhost"), "");
    assert_eq!(file_url_hostname("MYHOST"), "myhost");
    assert_eq!(file_url_hostname("my_host"), "my_host");
    assert_eq!(file_url_hostname("Bad Host"), "");
    assert_eq!(file_url_hostname("café"), "xn--caf-dma");
}
