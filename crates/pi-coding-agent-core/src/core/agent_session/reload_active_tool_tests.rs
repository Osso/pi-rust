use super::*;
use std::collections::HashSet;

#[test]
fn reload_active_tool_names_add_only_new_defaults_allowed_by_initial_configuration() {
    let previous_tool_names = HashSet::from(["read".to_owned(), "custom".to_owned()]);
    let active_tool_names = vec!["custom".to_owned(), "bash".to_owned(), "custom".to_owned()];
    let default_names = crate::core::tools::DEFAULT_ACTIVE_TOOL_NAMES
        .iter()
        .map(|name| name.as_str().to_owned())
        .collect::<Vec<_>>();

    let mut expected = vec!["custom".to_owned(), "bash".to_owned()];
    expected.extend(
        default_names
            .iter()
            .filter(|name| !previous_tool_names.contains(name.as_str()) && name.as_str() != "bash")
            .cloned(),
    );
    let restored = reload_active_tool_names(&previous_tool_names, active_tool_names.clone(), None);
    assert_eq!(restored, expected);
    assert_eq!(&restored[..4], ["custom", "bash", "edit", "write"]);
    assert!(!restored.iter().any(|name| name == "read"));

    let configured_tool_names = vec!["write".to_owned()];
    assert_eq!(
        reload_active_tool_names(
            &previous_tool_names,
            active_tool_names.clone(),
            Some(&configured_tool_names),
        ),
        ["custom", "bash", "write"]
    );

    let no_configured_tools = Vec::new();
    assert_eq!(
        reload_active_tool_names(&previous_tool_names, active_tool_names, Some(&no_configured_tools)),
        ["custom", "bash"]
    );
}
