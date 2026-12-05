use pi_js_compat::node_ignore::Ignore;

#[test]
fn additions_and_clone_do_not_reuse_stale_results() {
    let mut matcher = Ignore::default();
    assert!(!matcher.ignores("a/b").unwrap());
    matcher.add("a/");
    assert!(matcher.ignores("a/b").unwrap());
    let mut cloned = matcher.clone();
    cloned.add("!a/");
    assert!(!cloned.ignores("a/b").unwrap());
    assert!(matcher.ignores("a/b").unwrap());
}
