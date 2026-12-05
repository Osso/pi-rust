use pi_tui::autocomplete::CombinedAutocompleteProvider;

#[tokio::test]
async fn slash_hint_trims_only_trailing_cr_lf_before_joining_description() {
    use pi_tui::autocomplete::{CommandEntry, SlashCommand};

    for (hint, description, expected) in [
        ("", Some("Say hello"), Some("Say hello")),
        ("\r\n\n", Some("Say hello"), Some("Say hello")),
        ("\r\n", None, None),
        ("a\nb \r\n", None, Some("a\nb ")),
        ("x\r\n\u{2028}", Some("d\n"), Some("x\r\n\u{2028} — d\n")),
    ] {
        let command = SlashCommand {
            description: description.map(Into::into),
            argument_hint: Some(hint.into()),
            ..SlashCommand::new("hello")
        };
        let provider = CombinedAutocompleteProvider::new(vec![CommandEntry::Command(command)], ".", None);
        let suggestions = provider
            .get_suggestions(&["/hel".into()], 0, 4, Default::default())
            .await
            .unwrap();
        assert_eq!(
            suggestions.items[0].description,
            expected.map(Into::into),
            "hint: {hint:?}"
        );
    }
}
