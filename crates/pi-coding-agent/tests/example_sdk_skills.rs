use pi_js_compat::js_json::JsString;
#[path = "support/sdk_output.rs"]
mod sdk_output;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
#[path = "../examples/sdk/04_skills.rs"]
pub mod skills;
#[path = "support/sdk_examples.rs"]
mod support;

#[tokio::test]
async fn sdk04_skill_and_diagnostic_console_values_have_node_formatting() {
    for colors in [false, true] {
        let (home, options, requests) = support::fixture().await;
        for (name, content) in [
            (
                "browser-local",
                "---\nname: browser-local\ndescription: fixture\n---\nInstructions\n",
            ),
            (
                "missing-description",
                "---\nname: missing-description\n---\nInstructions\n",
            ),
        ] {
            let directory = home.path().join("agent/skills").join(name);
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join("SKILL.md"), content).unwrap();
        }
        let output = sdk_output::Output::default();
        let session = skills::run(options, output.clone(), colors).await.unwrap();
        let loaded = session.resource_loader().get_skills();
        assert_eq!(
            loaded.skills.iter().map(|skill| &skill.name).collect::<Vec<_>>(),
            [&JsString::from("browser-local"), &JsString::from("my-skill")]
        );
        let path = home.path().join("agent/skills/missing-description/SKILL.md");
        assert_eq!(loaded.diagnostics.len(), 1);
        assert_eq!(loaded.diagnostics[0].message, "description is required");
        let quote = |value: &str| {
            if colors {
                format!("\x1b[32m'{value}'\x1b[39m")
            } else {
                format!("'{value}'")
            }
        };
        let expected = format!(
            "Discovered skills: [ {}, {} ]\nWarnings: [\n  {{\n    type: {},\n    message: {},\n    path: {}\n  }}\n]\nSession created with filtered skills\n",
            quote("browser-local"),
            quote("my-skill"),
            quote("warning"),
            quote("description is required"),
            quote(path.to_str().unwrap())
        );
        assert_eq!(output.text(), expected);
        assert!(requests.lock().unwrap().is_empty());
    }
}
