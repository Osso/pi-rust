use pi_js_compat::js_json::JsString;

#[test]
fn posix_tmpdir_prefers_tmpdir_then_tmp_then_temp_and_strips_one_trailing_slash() {
    let cases: [(&[(&str, &str)], &str); 11] = [
        (&[], "/tmp"),
        (
            &[("TMPDIR", ""), ("TMP", "from-tmp"), ("TEMP", "from-temp")],
            "from-tmp",
        ),
        (&[("TMPDIR", "from-tmpdir"), ("TMP", "from-tmp")], "from-tmpdir"),
        (&[("TEMP", "from-temp/")], "from-temp"),
        (&[("TMPDIR", "/")], "/"),
        (&[("TMPDIR", "//")], "/"),
        (&[("TMPDIR", "///")], "//"),
        (&[("TMPDIR", "relative///")], "relative//"),
        (&[("TMPDIR", "é😀/")], "é😀"),
        (&[("TMPDIR", "backslash\\")], "backslash\\"),
        (&[("TMPDIR", ""), ("TMP", ""), ("TEMP", "temp//")], "temp/"),
    ];
    for (index, (env, expected)) in cases.into_iter().enumerate() {
        for key in ["TMPDIR", "TMP", "TEMP"] {
            pi_js_compat::process_env::remove(key);
        }
        for (key, value) in env {
            pi_js_compat::process_env::set(key, value);
        }
        assert_eq!(
            pi_js_compat::node_os::tmpdir(),
            JsString::from(expected),
            "case {index}"
        );
    }
    pi_js_compat::process_env::clear();
}
