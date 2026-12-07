use pi_coding_agent::cli::args::Mode;

#[test]
fn mode_names_match_typescript_literals() {
    assert_eq!(Mode::Text.as_str(), "text");
    assert_eq!(Mode::Json.as_str(), "json");
    assert_eq!(Mode::Rpc.as_str(), "rpc");
}
