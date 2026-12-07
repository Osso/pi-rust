use pi_coding_agent::core::tools::{ALL_TOOL_NAMES, ToolName, ToolsOptions, create_tool};
use pi_js_compat::js_json::JsString;

#[test]
fn tool_name_round_trips_the_source_names() {
    for name in ToolName::ALL {
        assert_eq!(ToolName::from_name(name.as_str()), Some(name));
    }
    assert_eq!(ToolName::from_name("unknown"), None);
}

#[test]
fn tool_factories_return_the_source_names_in_order() {
    let cwd = "/tmp/pi-tools-index-differential";

    let coding: Vec<String> =
        pi_coding_agent::core::tools::create_coding_tools(&JsString::from(cwd), ToolsOptions::default())
            .into_iter()
            .map(|tool| tool.name().to_owned())
            .collect();
    assert_eq!(coding, vec!["read", "bash", "edit", "write"]);

    let read_only: Vec<String> =
        pi_coding_agent::core::tools::create_read_only_tools(&JsString::from(cwd), ToolsOptions::default())
            .into_iter()
            .map(|tool| tool.name().to_owned())
            .collect();
    assert_eq!(
        read_only,
        vec!["read", "grep", "find", "ls", "outline", "symbol", "references"]
    );

    let all: Vec<String> = ToolName::ALL
        .iter()
        .map(|name| {
            let tool = create_tool(*name, &JsString::from(cwd), ToolsOptions::default());
            assert_eq!(name.as_str(), tool.name());
            name.as_str().to_owned()
        })
        .collect();
    assert_eq!(all.len(), ToolName::ALL.len());
    assert_eq!(
        all,
        ALL_TOOL_NAMES
            .iter()
            .map(|name| name.as_str().to_owned())
            .collect::<Vec<_>>()
    );
}
