use super::*;

#[test]
fn pr_has_priority_over_issue_and_captures_only_the_first_token() {
    let prompt = "Analyze GitHub issue(s): first\n  YOU ARE GIVEN ONE OR MORE GITHUB PR URLS:\n\u{feff}#314 #315";
    assert_eq!(extract(&prompt.into()).unwrap().target, "#314");
}
