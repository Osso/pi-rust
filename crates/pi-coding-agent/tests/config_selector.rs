//! Native resource toggles and UTF-16 behavior; exact frames also run against frozen TS.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use pi_coding_agent::core::package_manager::{
    MetadataOrigin, PathMetadata, ResolvedPaths, ResolvedResource, SourceScope,
};
use pi_coding_agent::core::settings_manager::{Settings, SettingsManager, SettingsManagerCreateOptions};
use pi_coding_agent::modes::interactive::components::config_selector::{
    ConfigSelectorComponent, ConfigSelectorOptions,
};
use pi_coding_agent::modes::interactive::theme::init_theme;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::{js_format, js_json};
use pi_tui::utils::strip_terminal_sequences;
use pi_tui::{Component, Focusable};

fn selector(resolved: ResolvedPaths, manager: Rc<RefCell<SettingsManager>>) -> ConfigSelectorComponent {
    selector_with_rows(resolved, manager, Rc::new(|| 24))
}

fn selector_with_rows(
    resolved: ResolvedPaths,
    manager: Rc<RefCell<SettingsManager>>,
    get_terminal_rows: Rc<dyn Fn() -> usize>,
) -> ConfigSelectorComponent {
    init_theme(None, false).unwrap();
    ConfigSelectorComponent::new(ConfigSelectorOptions {
        resolved_paths: resolved,
        settings_manager: manager,
        cwd: "/tmp/pi-config-native/project".into(),
        agent_dir: "/tmp/pi-config-native/agent".into(),
        on_close: Rc::new(|| {}),
        on_exit: Rc::new(|| {}),
        request_render: Rc::new(|| {}),
        get_terminal_rows,
    })
    .unwrap()
}

fn manager(settings: Settings) -> Rc<RefCell<SettingsManager>> {
    Rc::new(RefCell::new(SettingsManager::in_memory(
        settings,
        SettingsManagerCreateOptions {
            project_trusted: Some(true),
        },
    )))
}

fn resource(
    path: JsString,
    scope: SourceScope,
    origin: MetadataOrigin,
    source: &str,
    base: Option<JsString>,
) -> ResolvedPaths {
    ResolvedPaths {
        extensions: vec![ResolvedResource {
            path,
            enabled: true,
            metadata: PathMetadata {
                source: source.into(),
                scope,
                origin,
                base_dir: base,
            },
        }],
        ..Default::default()
    }
}

#[test]
fn unchanged_search_query_keeps_the_highlighted_resource() {
    let skill = |name: &str| ResolvedResource {
        path: format!("/agent/skills/{name}/SKILL.md").into(),
        enabled: true,
        metadata: PathMetadata {
            source: "auto".into(),
            scope: SourceScope::User,
            origin: MetadataOrigin::TopLevel,
            base_dir: None,
        },
    };
    let resolved = ResolvedPaths {
        skills: vec![skill("alpha-one"), skill("alpha-two")],
        ..Default::default()
    };
    let mut selector = selector(resolved, manager(Settings::new()));
    let list = selector.get_resource_list_mut();
    for character in "alpha".chars() {
        list.handle_input(&JsString::from(character.to_string()));
    }
    list.handle_input(&"\u{1b}[B".into());

    let highlighted = |selector: &mut ConfigSelectorComponent| {
        selector
            .render(80)
            .iter()
            .map(strip_terminal_sequences)
            .find(|line| line.contains(JsString::from(">")) && line.contains(JsString::from("[x]")))
            .unwrap()
    };
    assert!(highlighted(&mut selector).contains(JsString::from("alpha-two")));

    selector.get_resource_list_mut().handle_input(&"\u{1b}[D".into());

    assert!(highlighted(&mut selector).contains(JsString::from("alpha-two")));
}

#[test]
fn resource_list_uses_terminal_height_after_resize() {
    let rows = Rc::new(Cell::new(40));
    let rows_for_selector = Rc::clone(&rows);
    let get_terminal_rows = Rc::new(move || rows_for_selector.get());
    let skills = (1..=40)
        .map(|index| ResolvedResource {
            path: format!("/agent/skills/skill-{index:02}/SKILL.md").into(),
            enabled: true,
            metadata: PathMetadata {
                source: "auto".into(),
                scope: SourceScope::User,
                origin: MetadataOrigin::TopLevel,
                base_dir: None,
            },
        })
        .collect();
    let resolved = ResolvedPaths {
        skills,
        ..Default::default()
    };
    let mut selector = selector_with_rows(resolved, manager(Settings::new()), get_terminal_rows);
    let before = selector.get_resource_list_mut().render(80);
    assert!(
        before
            .iter()
            .any(|line| strip_terminal_sequences(line).contains(JsString::from("skill-01"))),
        "first selected item is not visible before resize: {before:?}"
    );

    rows.set(24);
    let after = selector.get_resource_list_mut().render(80);
    assert!(
        after
            .iter()
            .any(|line| strip_terminal_sequences(line).contains(JsString::from("skill-01"))),
        "first selected item is not visible after resize: {after:?}"
    );
    assert!(
        after.len() < before.len(),
        "viewport did not shrink: before={before:?}, after={after:?}"
    );
}

#[test]
fn package_toggles_write_only_the_resource_scope() {
    let settings: Settings = js_json::from_value(&js_json!({"packages":["npm:tools"]})).unwrap();
    let manager = manager(settings);
    let resolved = resource(
        "/tmp/pi-config-native/pkg/extensions/bar.ts".into(),
        SourceScope::User,
        MetadataOrigin::Package,
        "npm:tools",
        Some("/tmp/pi-config-native/pkg".into()),
    );
    let mut selector = selector(resolved, Rc::clone(&manager));
    for pattern in ["-extensions/bar.ts", "+extensions/bar.ts", "-extensions/bar.ts"] {
        selector.handle_input(&" ".into());
        assert_eq!(
            manager.borrow().get_global_settings().get("packages"),
            Some(&js_json!([{"source":"npm:tools","extensions":[pattern]}]))
        );
        assert_eq!(manager.borrow().get_project_settings().get("packages"), None);
    }
}

#[test]
fn project_top_level_toggle_replaces_only_its_exact_patterns() {
    let manager = manager(Settings::new());
    manager
        .borrow_mut()
        .set_project_extension_paths(&[
            "!extensions/local.ts".into(),
            "+extensions/local.ts".into(),
            "keep.ts".into(),
        ])
        .unwrap();
    let resolved = resource(
        "/tmp/pi-config-native/project/.pi/extensions/local.ts".into(),
        SourceScope::Project,
        MetadataOrigin::TopLevel,
        "auto",
        None,
    );
    let mut selector = selector(resolved, Rc::clone(&manager));
    for pattern in ["-extensions/local.ts", "+extensions/local.ts"] {
        selector.handle_input(&"\r".into());
        assert_eq!(
            manager.borrow().get_project_settings().get("extensions"),
            Some(&js_json!(["keep.ts", pattern]))
        );
        assert_eq!(manager.borrow().get_global_settings().get("extensions"), None);
    }
}

#[test]
fn raw_resource_name_query_and_persisted_pattern_keep_exact_units() {
    let raw = JsString::from_utf16(vec![b'x' as u16, 0xd800, b'y' as u16]);
    let base = JsString::from("/tmp/pi-config-native/agent");
    let path = js_format!("{}/extensions/{}.ts", base, raw);
    let resolved = resource(path, SourceScope::User, MetadataOrigin::TopLevel, "auto", Some(base));
    let manager = manager(Settings::new());
    let mut selector = selector(resolved, Rc::clone(&manager));
    selector.set_focused(true);
    selector.handle_input(&raw);
    let lines = selector.render(100);
    assert!(lines.iter().any(|line| strip_terminal_sequences(line).contains(&raw)));
    selector.handle_input(&" ".into());
    assert_eq!(
        manager.borrow().get_global_settings().get("extensions"),
        Some(&JsValue::Array(vec![JsValue::String(js_format!(
            "-extensions/{}.ts",
            raw
        ))]))
    );
    selector.invalidate();
    assert!(
        selector
            .render(100)
            .iter()
            .any(|line| strip_terminal_sequences(line).contains(&raw))
    );
}

#[test]
fn tab_does_not_change_resource_scope_or_header() {
    let manager = manager(Settings::new());
    let resolved = resource(
        "/tmp/pi-config-native/agent/extensions/a.ts".into(),
        SourceScope::User,
        MetadataOrigin::TopLevel,
        "auto",
        None,
    );
    let mut selector = selector(resolved, Rc::clone(&manager));
    selector.handle_input(&"\t".into());
    let lines = selector.render(100);
    assert_eq!(
        strip_terminal_sequences(&lines[3]),
        JsString::from(
            "Resource Configuration                                                      space toggle · esc close"
        )
    );
    selector.handle_input(&" ".into());
    assert_eq!(
        manager.borrow().get_global_settings().get("extensions"),
        Some(&js_json!(["-extensions/a.ts"]))
    );
    assert_eq!(manager.borrow().get_project_settings().get("extensions"), None);
}

#[test]
fn gap_interactive_config_paging_and_toggle_render_callbacks() {
    init_theme(None, false).unwrap();
    let manager = manager(Settings::new());
    let requests = Rc::new(Cell::new(0));
    let observed = requests.clone();
    let resolved = ResolvedPaths {
        extensions: (1..=7)
            .map(|i| ResolvedResource {
                path: format!("/tmp/pi-config-native/agent/extensions/{i}.ts").into(),
                enabled: true,
                metadata: PathMetadata {
                    source: "settings".into(),
                    scope: SourceScope::User,
                    origin: MetadataOrigin::TopLevel,
                    base_dir: None,
                },
            })
            .collect(),
        ..Default::default()
    };
    let mut component = ConfigSelectorComponent::new(ConfigSelectorOptions {
        resolved_paths: resolved,
        settings_manager: manager.clone(),
        cwd: "/tmp/pi-config-native/project".into(),
        agent_dir: "/tmp/pi-config-native/agent".into(),
        on_close: Rc::new(|| {}),
        on_exit: Rc::new(|| {}),
        request_render: Rc::new(move || observed.set(observed.get() + 1)),
        get_terminal_rows: Rc::new(|| 15),
    })
    .unwrap();
    let frame = |component: &mut ConfigSelectorComponent| {
        component
            .get_resource_list_mut()
            .render(80)
            .iter()
            .skip(2)
            .map(strip_terminal_sequences)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        frame(&mut component),
        vec![
            "  User settings",
            "    Extensions",
            ">     [x] 1.ts",
            "      [x] 2.ts",
            "  (1/7)"
        ]
    );
    component.handle_input(&"\u{1b}[6~".into());
    assert_eq!(
        frame(&mut component),
        vec![
            "      [x] 3.ts",
            "      [x] 4.ts",
            ">     [x] 5.ts",
            "      [x] 6.ts",
            "  (5/7)"
        ]
    );
    assert_eq!(requests.get(), 0);
    component.handle_input(&" ".into());
    assert_eq!(
        frame(&mut component),
        vec![
            "      [x] 3.ts",
            "      [x] 4.ts",
            ">     [ ] 5.ts",
            "      [x] 6.ts",
            "  (5/7)"
        ]
    );
    assert_eq!(requests.get(), 1);
    assert_eq!(
        manager.borrow().get_global_settings().get("extensions"),
        Some(&js_json!(["-extensions/5.ts"]))
    );
    component.handle_input(&"\u{1b}[5~".into());
    assert_eq!(
        frame(&mut component),
        vec![
            "  User settings",
            "    Extensions",
            ">     [x] 1.ts",
            "      [x] 2.ts",
            "  (1/7)"
        ]
    );
}
