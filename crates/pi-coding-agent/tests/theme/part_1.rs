use super::*;

#[test]
fn detects_terminal_background_and_theme_settings() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_detection_probe", package.path(), agent.path(), &[]);
}

#[test]
fn resolves_theme_export_colors() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    let dark: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json")).unwrap(),
    )
    .unwrap();
    let mut vars = dark["vars"].clone();
    vars["pageBgVar"] = serde_json::json!("#112233");
    vars["pageBgAlias"] = serde_json::json!("pageBgVar");
    vars["infoBgVar"] = serde_json::json!("#445566");
    vars["cardBgVar"] = serde_json::json!("#223344");
    let mut custom = dark.clone();
    custom["name"] = serde_json::json!("custom-export-vars");
    custom["vars"] = vars;
    custom["export"] = serde_json::json!({
        "pageBg": "pageBgAlias",
        "cardBg": "cardBgVar",
        "infoBg": "infoBgVar",
    });
    fs::write(
        agent.path().join("themes/custom-export-vars.json"),
        serde_json::to_string(&custom).unwrap(),
    )
    .unwrap();

    let mut recursive_vars = dark["vars"].clone();
    recursive_vars["deepPageBg"] = serde_json::json!("#abcdef");
    recursive_vars["pageBgAlias"] = serde_json::json!("deepPageBg");
    recursive_vars["cardBgAnsi"] = serde_json::json!(24);
    let mut recursive = dark;
    recursive["name"] = serde_json::json!("custom-export-recursive");
    recursive["vars"] = recursive_vars;
    recursive["export"] = serde_json::json!({
        "pageBg": "pageBgAlias",
        "cardBg": "cardBgAnsi",
        "infoBg": "",
    });
    fs::write(
        agent.path().join("themes/custom-export-recursive.json"),
        serde_json::to_string(&recursive).unwrap(),
    )
    .unwrap();

    run_theme_probe("theme_export_probe", package.path(), agent.path(), &[]);
}

#[test]
fn invalid_builtin_color_index_matches_frozen_error() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    let theme_path = package.path().join("theme/dark.json");
    let mut dark: serde_json::Value = serde_json::from_slice(&fs::read(&theme_path).unwrap()).unwrap();
    dark["colors"]["accent"] = serde_json::json!(-1);
    dark["export"] = serde_json::json!({"pageBg": -1, "cardBg": 24});
    fs::write(&theme_path, serde_json::to_vec(&dark).unwrap()).unwrap();

    run_theme_probe("theme_invalid_builtin_color_probe", package.path(), agent.path(), &[]);
}

#[test]
fn lists_themes_by_content_name() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    let dark: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json")).unwrap(),
    )
    .unwrap();
    let mut custom = dark;
    custom["name"] = serde_json::json!("bar");
    let theme_path = agent.path().join("themes/foo.json");
    fs::write(&theme_path, serde_json::to_string(&custom).unwrap()).unwrap();
    fs::write(agent.path().join("themes/broken.json"), "{ not json").unwrap();

    let output_path = agent.path().join("available.json");
    run_theme_probe(
        "theme_picker_probe",
        package.path(),
        agent.path(),
        &[("THEME_PROBE_OUT", output_path.as_os_str().to_owned())],
    );
    let available = read_json_file(&output_path);
    let names: Vec<&str> = available["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert_eq!(names, ["bar", "dark", "light"]);
    assert!(!names.contains(&"foo"));
    let with_paths = available["withPaths"].as_array().unwrap();
    assert!(with_paths.contains(&serde_json::json!({"name": "bar", "path": theme_path})));
    assert!(!with_paths.iter().any(|entry| entry["name"] == "foo"));
}

#[test]
fn loads_color_modes_and_global_theme_state() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_global_probe", package.path(), agent.path(), &[]);
}

#[test]
fn resolves_theme_colors_in_key_order() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    let output_path = agent.path().join("resolved.json");
    run_theme_probe(
        "theme_resolved_probe",
        package.path(),
        agent.path(),
        &[("THEME_PROBE_OUT", output_path.as_os_str().to_owned())],
    );
    let resolved = read_json_file(&output_path);
    let pairs = resolved["dark"].as_array().unwrap();
    let first = pairs[0].as_array().unwrap();
    assert_eq!(first[0], "accent");
    assert_eq!(first[1], "#8abeb7");
    let find = |key: &str| {
        pairs
            .iter()
            .find(|pair| pair.as_array().unwrap()[0] == key)
            .map(|pair| pair.as_array().unwrap()[1].as_str().unwrap().to_owned())
    };
    assert_eq!(find("thinkingMax"), None);
    assert_eq!(find("scrollbarThumb"), None);
    assert_eq!(find("searchMatchBg"), None);
    assert_eq!(find("searchMatchText"), None);
    assert_eq!(find("bashMode").as_deref(), Some("#b5bd68"));
    assert_eq!(pairs.len(), 51);
}

#[test]
fn validates_theme_json_and_names() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_validation_probe", package.path(), agent.path(), &[]);
}

#[test]
fn maps_file_paths_to_languages() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_language_probe", package.path(), agent.path(), &[]);
}

#[test]
fn unscoped_highlight_uses_theme_text_color() {
    let package = fixture_package_dir();
    let agent = fixture_agent_dir();
    run_theme_probe("theme_unscoped_highlight_probe", package.path(), agent.path(), &[]);
}

#[test]
fn missing_builtin_themes_return_errors() {
    let package = tempfile::tempdir().expect("package fixture dir");
    let agent = fixture_agent_dir();
    run_theme_probe("theme_missing_builtin_probe", package.path(), agent.path(), &[]);
}
