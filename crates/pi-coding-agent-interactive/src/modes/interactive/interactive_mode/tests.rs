use super::*;
use crate::modes::interactive::loaded_resources_format::{
    DisplaySourceInfo, ScopeGroupKind, find_source_info_for_path, get_compact_display_path_segments,
    get_compact_extension_label, get_display_source_info,
};
use crate::utils::paths::relative_path;

fn js_path(path: &Path) -> JsString {
    JsString::from(path.to_str().expect("utf-8 test path"))
}

fn init_dark_theme() {
    let theme_dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent")).join("theme");
    let dark = crate::modes::interactive::theme::load_theme_from_path(&js_path(&theme_dir.join("dark.json")), None)
        .expect("dark theme");
    let light = crate::modes::interactive::theme::load_theme_from_path(&js_path(&theme_dir.join("light.json")), None)
        .expect("light theme");
    crate::modes::interactive::theme::set_registered_themes(vec![
        std::sync::Arc::new(dark),
        std::sync::Arc::new(light),
    ])
    .expect("register fixture themes");
    crate::modes::interactive::theme::init_theme(Some(&JsString::from("dark")), false).expect("dark theme");
}

fn source_info(path: &str, source: &str, scope: SourceScope, base_dir: Option<&str>) -> SourceInfo {
    SourceInfo {
        path: JsString::from(path.to_owned()),
        source: JsString::from(source.to_owned()),
        scope,
        origin: crate::core::source_info::SourceOrigin::TopLevel,
        base_dir: base_dir.map(str::to_owned).map(JsString::from),
    }
}

#[test]
fn quote_if_needed_matches_shell_safe_rule() {
    assert_eq!(quote_if_needed(&JsString::from("simple-value_1.2")), "simple-value_1.2");
    assert_eq!(quote_if_needed(&JsString::from("")), "''");
    assert_eq!(quote_if_needed(&JsString::from("a b")), "'a b'");
    assert_eq!(quote_if_needed(&JsString::from("it's")), "'it'\\''s'");
}

#[test]
fn follow_up_preview_matches_source() {
    assert_eq!(
        format_follow_up_preview("- agent: helper\nMessage:\nPlease check the build now"),
        "Follow-up from helper: Please check the build now"
    );
    assert_eq!(
        format_follow_up_preview(GENERIC_GOAL_CONTINUATION),
        "Follow-up from goal: Continue working toward the active goal. Ask quest…"
    );
    assert_eq!(
        format_follow_up_preview("Continue working toward the active goal."),
        "Follow-up from unknown: Continue working toward the active goal."
    );
    let long = format!("- agent: a\nMessage:\n{}", "x".repeat(60));
    assert_eq!(
        format_follow_up_preview(&long),
        format!("Follow-up from a: {}…", "x".repeat(50))
    );
}

#[test]
fn compact_extension_labels_follow_source_abbreviations() {
    let extensions = vec![
        (JsString::from("/tmp/extensions/answer.ts"), None),
        (JsString::from("/tmp/extensions/btw.ts"), None),
    ];
    assert_eq!(
        get_compact_extension_labels(&extensions).unwrap(),
        vec!["answer.ts".to_owned(), "btw.ts".to_owned()]
    );
}

#[test]
fn compact_extension_labels_compare_whole_segments_and_keep_duplicate_labels() {
    let raw = JsString::from_utf16(vec![0xd800]);
    let extensions = vec![
        (JsString::from("one"), None),
        (JsString::from(r"~\first\one\index.js"), None),
        (JsString::from("first/one/index.ts"), None),
        (JsString::from("prefix/") + &raw + "/one/index.ts", None),
        (JsString::from("two/stone"), None),
    ];
    assert_eq!(
        get_compact_extension_labels(&extensions).unwrap(),
        vec![
            JsString::from("one"),
            "first/one".into(),
            "first/one".into(),
            raw + "/one",
            "stone".into()
        ]
    );
}

#[test]
fn compact_extension_labels_strip_index_and_disambiguate() {
    let extensions = vec![
        (
            JsString::from("/tmp/alpha/one/index.ts"),
            Some(source_info(
                "/tmp/alpha/one/index.ts",
                "cli",
                SourceScope::Temporary,
                Some("/tmp/alpha"),
            )),
        ),
        (
            JsString::from("/tmp/beta/one/index.ts"),
            Some(source_info(
                "/tmp/beta/one/index.ts",
                "cli",
                SourceScope::Temporary,
                Some("/tmp/beta"),
            )),
        ),
        (
            JsString::from("/tmp/gamma/one/index.ts"),
            Some(source_info(
                "/tmp/gamma/one/index.ts",
                "cli",
                SourceScope::Temporary,
                Some("/tmp/gamma"),
            )),
        ),
    ];
    assert_eq!(
        get_compact_extension_labels(&extensions).unwrap(),
        vec!["alpha/one".to_owned(), "beta/one".to_owned(), "gamma/one".to_owned()]
    );
}

#[test]
fn package_short_paths_outside_the_base_use_the_frozen_source_match() {
    let base = "/fixture/node_modules/pkg";
    for (path, dir, expected) in [
        ("/fixture/node_modules/other/extensions/index.ts", base, "index.ts"),
        ("/fixture/node_modules/pkg/..notes/test.ts", base, "test.ts"),
        (
            r"plain\node_modules\pkg\extensions\index.ts",
            "",
            r"plain\node_modules\pkg\extensions\index.ts",
        ),
    ] {
        let npm = source_info(path, "npm:pkg", SourceScope::Project, Some(dir));
        assert_eq!(get_short_path(&path.into(), Some(&npm)).unwrap(), expected, "{path}");
    }
}

#[test]
fn compact_package_labels_match_source() {
    let npm = source_info(
        "/tmp/project/.pi/npm/node_modules/pi-markdown-preview/extensions/index.ts",
        "npm:pi-markdown-preview",
        SourceScope::Project,
        Some("/tmp/project/.pi/npm/node_modules/pi-markdown-preview"),
    );
    assert_eq!(
        get_compact_extension_label(
            &JsString::from("/tmp/project/.pi/npm/node_modules/pi-markdown-preview/extensions/index.ts"),
            Some(&npm)
        )
        .unwrap(),
        "pi-markdown-preview"
    );

    let git = source_info(
        "/tmp/project/.pi/git/github.com/HazAT/pi-interactive-subagents/extensions/subagents/index.ts",
        "git:github.com/HazAT/pi-interactive-subagents",
        SourceScope::Project,
        Some("/tmp/project/.pi/git/github.com/HazAT/pi-interactive-subagents"),
    );
    assert_eq!(
        get_compact_extension_label(
            &JsString::from(
                "/tmp/project/.pi/git/github.com/HazAT/pi-interactive-subagents/extensions/subagents/index.ts"
            ),
            Some(&git)
        )
        .unwrap(),
        "HazAT/pi-interactive-subagents:subagents"
    );
}

#[test]
fn display_source_info_scope_labels_match_source() {
    assert_eq!(
        get_display_source_info(None),
        DisplaySourceInfo {
            label: JsString::from("project"),
            scope_label: None,
            color: ThemeColor::Muted,
        }
    );
    let temporary = source_info("/tmp/x.ts", "local", SourceScope::Temporary, None);
    assert_eq!(
        get_display_source_info(Some(&temporary)),
        DisplaySourceInfo {
            label: JsString::from("path"),
            scope_label: Some(JsString::from("temp")),
            color: ThemeColor::Muted,
        }
    );
    let cli = source_info("/tmp/x.ts", "cli", SourceScope::Temporary, None);
    assert_eq!(get_display_source_info(Some(&cli)).label, "path");
}

#[test]
fn scope_groups_order_project_user_path_and_sort_paths() {
    init_dark_theme();
    let items = [
        ("/tmp/cli", "cli", SourceScope::User),
        ("/home/u/.pi/skills/c", "local", SourceScope::User),
        ("/tmp/project/.pi/skills/b", "local", SourceScope::Project),
        ("/tmp/project/.pi/skills/a", "local", SourceScope::Project),
        ("/pkg/b", "npm:pkg", SourceScope::Project),
        ("/repo/a", "git:repo", SourceScope::Project),
        ("/pkg/a", "npm:pkg", SourceScope::Project),
    ];
    let explicit_items = items.into_iter().map(|(path, source, scope)| ScopeGroupItem {
        path: path.into(),
        source_info: Some(source_info(path, source, scope, None)),
    });
    let implicit_item = ScopeGroupItem {
        path: "/tmp/project/.pi/skills/c".into(),
        source_info: None,
    };
    let groups = build_scope_groups(explicit_items.chain([implicit_item]));
    assert_eq!(
        groups.iter().map(|group| group.scope).collect::<Vec<_>>(),
        vec![ScopeGroupKind::Project, ScopeGroupKind::User, ScopeGroupKind::Path]
    );
    assert_eq!(groups[0].paths.len(), 3);
    assert_eq!(groups[0].packages.len(), 2);
    let output = format_scope_groups(&groups, |item| Ok(item.path.clone()), |item, _| Ok(item.path.clone())).unwrap();
    assert_eq!(
        pi_tui::utils::strip_terminal_sequences(&output),
        concat!(
            "  project\n",
            "    /tmp/project/.pi/skills/a\n",
            "    /tmp/project/.pi/skills/b\n",
            "    /tmp/project/.pi/skills/c\n",
            "    git:repo\n",
            "      /repo/a\n",
            "    npm:pkg\n",
            "      /pkg/a\n",
            "      /pkg/b\n",
            "  user\n",
            "    /home/u/.pi/skills/c\n",
            "  path\n",
            "    /tmp/cli",
        )
    );
}

#[test]
fn find_source_info_walks_parent_directories() {
    let mut infos = HashMap::new();
    infos.insert(
        JsString::from("/tmp/project/.pi/npm/node_modules/pkg"),
        source_info(
            "/tmp/project/.pi/npm/node_modules/pkg",
            "npm:pkg",
            SourceScope::Project,
            None,
        ),
    );
    let found = find_source_info_for_path(
        &JsString::from("/tmp/project/.pi/npm/node_modules/pkg/extensions/a.ts"),
        &infos,
    );
    assert_eq!(found.map(|info| &info.source), Some(&JsString::from("npm:pkg")));
}

#[test]
fn diagnostics_render_collision_groups_and_other_entries() {
    init_dark_theme();
    let diagnostics = vec![
        ResourceDiagnostic {
            diagnostic_type: ResourceDiagnosticType::Collision,
            message: JsString::from("collision"),
            path: None,
            collision: Some(crate::core::diagnostics::ResourceCollision {
                resource_type: crate::core::diagnostics::ResourceType::Skill,
                name: JsString::from("commit"),
                winner_path: JsString::from("/a/winner"),
                loser_path: JsString::from("/b/loser"),
                winner_source: None,
                loser_source: None,
            }),
        },
        ResourceDiagnostic {
            diagnostic_type: ResourceDiagnosticType::Warning,
            message: JsString::from("bad file"),
            path: Some(JsString::from("/c/file")),
            collision: None,
        },
    ];
    let output = format_diagnostics(&diagnostics, &HashMap::new()).unwrap();
    let plain = pi_tui::utils::strip_terminal_sequences(&output);
    assert!(plain.contains("\"commit\" collision:"));
    assert!(plain.contains("✓ /a/winner"));
    assert!(plain.contains("✗ /b/loser (skipped)"));
    assert!(plain.contains("  /c/file"));
    assert!(plain.contains("    bad file"));
}

#[test]
fn diagnostics_show_a_path_row_only_for_nonempty_paths() {
    init_dark_theme();
    let diagnostics = [None, Some("".into()), Some(" ".into())].map(|path| ResourceDiagnostic {
        diagnostic_type: ResourceDiagnosticType::Warning,
        message: "issue".into(),
        path,
        collision: None,
    });
    let output = format_diagnostics(&diagnostics, &HashMap::new()).unwrap();
    assert_eq!(
        pi_tui::utils::strip_terminal_sequences(output),
        "  issue\n  issue\n   \n    issue"
    );
}

#[test]
fn compact_list_sorts_and_trims() {
    init_dark_theme();
    let output = format_compact_list(
        &[
            JsString::from("read"),
            JsString::from(" bash "),
            JsString::default(),
            JsString::from("edit"),
        ],
        true,
    );
    let plain = pi_tui::utils::strip_terminal_sequences(&output);
    assert_eq!(plain, "  bash, edit, read");
}

#[test]
fn extension_display_path_strips_index() {
    assert_eq!(
        format_extension_display_path(&"/fixture/index.js/index.ts".into()).unwrap(),
        "/fixture"
    );
    assert_eq!(
        format_extension_display_path(&"/fixture/index.ts/index.js".into()).unwrap(),
        "/fixture/index.ts"
    );
    assert_eq!(
        format_extension_display_path(&JsString::from("/tmp/extensions/plan-mode/index.ts")).unwrap(),
        "/tmp/extensions/plan-mode"
    );
    assert_eq!(
        format_extension_display_path(&JsString::from("/tmp/extensions/plan-mode/index.js")).unwrap(),
        "/tmp/extensions/plan-mode"
    );
    assert_eq!(
        format_extension_display_path(&JsString::from("/tmp/extensions/webfetch.ts")).unwrap(),
        "/tmp/extensions/webfetch.ts"
    );
}

#[test]
fn expandable_text_switches_bodies() {
    use pi_tui::tui::Component;

    let mut text = ExpandableText::new(
        || JsString::from("collapsed"),
        || JsString::from("expanded"),
        false,
        0,
        0,
    );
    assert_eq!(text.render(40)[0].trim_end(), "collapsed");
    text.set_expanded(true);
    assert_eq!(text.render(40)[0].trim_end(), "expanded");
    text.set_expanded(false);
    assert_eq!(text.render(40)[0].trim_end(), "collapsed");
}

#[test]
fn expandable_text_reads_its_getters_on_every_toggle() {
    use pi_tui::tui::Component;

    // Frozen loaded-resource headers re-read the live theme when expansion toggles.
    let header = Rc::new(RefCell::new(JsString::from("[old]")));
    let collapsed = Rc::clone(&header);
    let expanded = Rc::clone(&header);
    let mut text = ExpandableText::new(
        move || js_format!("{} collapsed", &*collapsed.borrow()),
        move || js_format!("{} expanded", &*expanded.borrow()),
        false,
        0,
        0,
    );
    *header.borrow_mut() = JsString::from("[new]");
    assert_eq!(text.render(40)[0].trim_end(), "[old] collapsed");
    text.set_expanded(true);
    assert_eq!(text.render(40)[0].trim_end(), "[new] expanded");
}

#[test]
fn path_segments_ignore_root_and_home_markers() {
    assert_eq!(
        get_compact_display_path_segments(&JsString::from("/tmp/x/index.ts")).unwrap(),
        vec!["tmp".to_owned(), "x".to_owned(), "index.ts".to_owned()]
    );
}

#[test]
fn uncaught_crash_exits_129_for_a_dead_terminal_before_checking_shutdown() {
    assert_eq!(crash_action(true, true), CrashAction::EmergencyExit);
    assert_eq!(crash_action(true, false), CrashAction::EmergencyExit);
}

#[test]
fn uncaught_crash_exits_one_while_already_shutting_down() {
    assert_eq!(crash_action(false, true), CrashAction::ExitOne);
}

#[test]
fn uncaught_crash_restores_the_terminal_otherwise() {
    assert_eq!(crash_action(false, false), CrashAction::RestoreAndReport);
}

#[test]
fn terminal_errors_route_dead_raw_mode_and_other_errors_separately() {
    let eio = std::io::Error::from_raw_os_error(rustix::io::Errno::IO.raw_os_error());
    let enospc = std::io::Error::from_raw_os_error(rustix::io::Errno::NOSPC.raw_os_error());
    let bun_raw_mode = std::io::Error::other("setRawMode failed with errno: 5");

    assert_eq!(terminal_error_action(&eio), TerminalErrorAction::EmergencyExit);
    assert_eq!(terminal_error_action(&bun_raw_mode), TerminalErrorAction::Ignore);
    assert_eq!(terminal_error_action(&enospc), TerminalErrorAction::Rethrow);
    assert_eq!(
        terminal_error_action(&std::io::Error::other("write failed")),
        TerminalErrorAction::Rethrow
    );
}

#[test]
fn only_io_error_payloads_can_be_dead_terminal_errors() {
    let eio = std::io::Error::from_raw_os_error(rustix::io::Errno::IO.raw_os_error());
    let plain = std::io::Error::other("write failed");

    assert!(payload_is_dead_terminal_error(&eio));
    assert!(!payload_is_dead_terminal_error(&plain));
    assert!(!payload_is_dead_terminal_error(&String::from("EIO")));
}

#[test]
fn pathbuf_components_are_used_for_relative_paths() {
    assert_eq!(relative_path("/tmp/a", "/tmp/a/b"), Ok(JsString::from("b")));
    assert!(matches!(
        Path::new("/tmp/a").components().next(),
        Some(std::path::Component::RootDir)
    ));
}

#[test]
fn directory_completion_offers_root_shortcuts_without_reading_the_cwd() {
    let missing_cwd = JsString::from("/nonexistent/pi-root-shortcut-cwd");
    for (prefix, value, label) in [
        ("~", "~/", "~/"),
        ("..", "../", "../"),
        (".", "./", "./"),
        ("\"~", "\"~/\"", "~/"),
    ] {
        let items = get_directory_completions(&prefix.into(), &missing_cwd);
        assert_eq!(items.len(), 1, "{prefix}");
        assert_eq!(items[0].value, JsString::from(value), "{prefix}");
        assert_eq!(items[0].label, JsString::from(label), "{prefix}");
    }
    assert!(get_directory_completions(&"~x".into(), &missing_cwd).is_empty());
}
