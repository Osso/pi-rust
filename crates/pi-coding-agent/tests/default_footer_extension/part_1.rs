use super::*;

#[tokio::test]
async fn renders_stats_without_cache_or_auto_fields() {
    let fixture = fixture(
        session_with_usage(412_000.0, 33_000.0, 9.389),
        Some(ContextUsage {
            tokens: Some(1.0),
            context_window: 272_000.0,
            percent: Some(60.9),
        }),
        Some(test_model(false)),
    )
    .await;
    let footer = component(
        &fixture,
        Some(DefaultFooterAgentLifecycleCounts {
            running: 2,
            waiting_for_input: 3,
            steering_pending: 1,
            background_jobs: 7,
        }),
    );
    let lines = footer.render(160);
    let stats = strip_ansi(&lines[1]);
    assert!(stats.contains("agents 6 jobs 7 cost $9.39 ctx 60.9%/272k"), "{stats:?}");
    assert!(!stats.contains("in 412k"));
    assert!(!stats.contains("out 33k"));
    assert!(!stats.contains("R13M"));
    assert!(!stats.contains("CH99.6%"));
    assert!(!stats.contains("auto"));
    let theme = current_theme_if_initialized().expect("theme");
    assert!(!lines[1].contains(theme.fg(ThemeColor::Dim, "in 412k")));
    assert!(lines[1].contains(&js_format!(
        "{}60.9%{}",
        theme.fg(ThemeColor::Dim, "ctx "),
        theme.fg(ThemeColor::Dim, "/272k")
    )));
}

#[tokio::test]
async fn footer_renders_raw_session_and_selected_agent_names() {
    use pi_coding_agent::bundled_extensions::default_footer::DefaultFooterSelectedAgent;
    let name = JsString::from("session-") + JsString::from_utf16(vec![0xd800]);
    let agent = JsString::from("agent-") + JsString::from_utf16(vec![0xdfff]);
    let mut session = session_with_usage(0.0, 0.0, 0.0);
    session.set_session_name(Some(&name), None).unwrap();
    let fixture = fixture(session, None, Some(test_model(false))).await;
    let footer = create_default_footer_component(DefaultFooterComponentInput {
        ctx: fixture.harness.context(),
        footer_data: fixture.footer_data,
        theme: current_theme_if_initialized().unwrap().into(),
        get_agent_counts: None,
        get_selected_agent: Some(Arc::new(move || {
            Some(DefaultFooterSelectedAgent {
                display_name: agent.clone(),
                lifecycle: AgentLifecycle::WaitingForInput,
                slot_index: Some(2),
            })
        })),
        get_pull_request: None,
        get_reply_speed: None,
    });
    let lines = footer.render_checked(240).unwrap();
    assert_eq!(strip_ansi(&lines[0]), JsString::from("/tmp/project (main) • ") + name);
    assert!(
        strip_ansi(&lines[1])
            .contains(JsString::from("selected #2 agent-") + JsString::from_utf16(vec![0xdfff]) + " waiting for input")
    );
}

#[tokio::test]
async fn footer_blanks_control_characters_in_the_session_name() {
    let mut session = session_with_usage(0.0, 0.0, 0.0);
    session
        .set_session_name(Some(&JsString::from("evil\u{1b}]2;PWNED\u{7}tail")), None)
        .unwrap();
    let fixture = fixture(session, None, Some(test_model(false))).await;
    let footer = create_default_footer_component(DefaultFooterComponentInput {
        ctx: fixture.harness.context(),
        footer_data: fixture.footer_data,
        theme: current_theme_if_initialized().unwrap().into(),
        get_agent_counts: None,
        get_selected_agent: None,
        get_pull_request: None,
        get_reply_speed: None,
    });
    let lines = footer.render_checked(240).unwrap();
    assert!(!lines[0].contains("\u{1b}]2;"), "{:?}", lines[0]);
    assert_eq!(
        strip_ansi(&lines[0]),
        JsString::from("/tmp/project (main) • evil ]2;PWNED tail")
    );
}

#[tokio::test]
async fn footer_renders_cost_rounding_boundaries() {
    for (cost, expected) in [
        (0.0, None),
        (-0.0, None),
        (0.004, Some("cost $0.00")),
        (0.006, Some("cost $0.01")),
        (9.995, Some("cost $9.99")),
        (-0.006, Some("cost $-0.01")),
    ] {
        let fixture = fixture(session_with_usage(0.0, 0.0, cost), None, Some(test_model(false))).await;
        let footer = component(&fixture, None);
        let lines = footer.render(160);
        let stats = strip_ansi(&lines[1]);
        match expected {
            Some(expected) => assert!(stats.contains(format!("{expected} ctx ")), "{stats:?}"),
            None => assert!(!stats.contains("cost $"), "{stats:?}"),
        }
    }
}

#[tokio::test]
async fn unknown_context_usage_is_fully_dimmed() {
    let fixture = fixture(
        session_with_usage(0.0, 0.0, 0.0),
        Some(ContextUsage {
            tokens: None,
            context_window: 272_000.0,
            percent: None,
        }),
        Some(test_model(false)),
    )
    .await;
    let footer = component(&fixture, None);
    let line = &footer.render(160)[1];
    let theme = current_theme_if_initialized().expect("theme");
    assert!(line.contains(theme.fg(ThemeColor::Dim, "ctx ?/272k")));
    assert!(strip_ansi(line).contains("ctx ?/272k"));
}

#[tokio::test]
async fn narrow_footer_truncates_but_keeps_agent_count() {
    let fixture = fixture(
        session_with_usage(412_000.0, 33_000.0, 9.389),
        Some(ContextUsage {
            tokens: Some(1.0),
            context_window: 272_000.0,
            percent: Some(60.9),
        }),
        Some(test_model(false)),
    )
    .await;
    let footer = component(
        &fixture,
        Some(DefaultFooterAgentLifecycleCounts {
            running: 2,
            waiting_for_input: 3,
            steering_pending: 1,
            background_jobs: 0,
        }),
    );
    let line = &footer.render(24)[1];
    assert!(visible_width(line) <= 24);
    assert!(strip_ansi(line).contains("agents 6"));
}

#[tokio::test]
async fn shows_pull_request_between_branch_and_session_name() {
    let mut session = SessionManager::in_memory(Some(&JsString::from("/tmp/project")), None).expect("session");
    session
        .set_session_name(Some(&JsString::from("deploy check")), None)
        .expect("set session name");
    let fixture = fixture(session, None, Some(test_model(false))).await;
    let pull_request = PullRequest {
        number: 41_208,
        url: "https://github.com/earendil-works/pi/pull/41208".into(),
        state: PullRequestState::Open,
        checks: PullRequestChecks {
            passed: 4,
            running: 1,
            failed: 0,
        },
    };
    let footer = create_default_footer_component(DefaultFooterComponentInput {
        ctx: fixture.harness.context(),
        footer_data: Arc::clone(&fixture.footer_data),
        get_agent_counts: None,
        get_selected_agent: None,
        get_pull_request: Some(Arc::new(move || Some(pull_request.clone()))),
        get_reply_speed: None,
        theme: current_theme_if_initialized().expect("theme").into(),
    });
    let line = &footer.render(160)[0];
    assert!(line.contains(hyperlink("#41208", "https://github.com/earendil-works/pi/pull/41208")));
    assert_eq!(
        strip_ansi(line),
        JsString::from("/tmp/project (main) #41208 ✓ 4 ○ 1 • deploy check")
    );
}

#[tokio::test]
async fn pull_request_colors_states_and_omits_zero_check_groups() {
    let fixture = fixture(session_with_usage(0.0, 0.0, 0.0), None, Some(test_model(false))).await;
    let theme = current_theme_if_initialized().expect("theme");
    let url = "https://github.com/earendil-works/pi/pull/41208";
    let closed = PullRequest {
        number: 41_208,
        url: url.into(),
        state: PullRequestState::Closed,
        checks: PullRequestChecks {
            passed: 0,
            running: 0,
            failed: 2,
        },
    };
    let footer = create_default_footer_component(DefaultFooterComponentInput {
        ctx: fixture.harness.context(),
        footer_data: Arc::clone(&fixture.footer_data),
        get_agent_counts: None,
        get_selected_agent: None,
        get_pull_request: Some(Arc::new(move || Some(closed.clone()))),
        get_reply_speed: None,
        theme: Arc::clone(&theme).into(),
    });
    let line = &footer.render(160)[0];
    assert!(line.contains(theme.fg(ThemeColor::Error, hyperlink("#41208", url))));
    assert!(line.contains(theme.fg(ThemeColor::Error, "✗ 2")));
    assert!(!line.contains("✓"));
    assert!(!line.contains("○"));

    let merged = PullRequest {
        number: 41_208,
        url: url.into(),
        state: PullRequestState::Merged,
        checks: PullRequestChecks {
            passed: 4,
            running: 0,
            failed: 0,
        },
    };
    let footer = create_default_footer_component(DefaultFooterComponentInput {
        ctx: fixture.harness.context(),
        footer_data: Arc::clone(&fixture.footer_data),
        get_agent_counts: None,
        get_selected_agent: None,
        get_pull_request: Some(Arc::new(move || Some(merged.clone()))),
        get_reply_speed: None,
        theme: Arc::clone(&theme).into(),
    });
    let line = &footer.render(160)[0];
    assert!(line.contains(theme.fg(ThemeColor::Accent, hyperlink("#41208", url))));
    assert!(line.contains(theme.fg(ThemeColor::Success, "✓ 4")));
    assert!(!line.contains("○"));
    assert!(!line.contains("✗"));
}

#[tokio::test]
async fn hides_pull_request_without_a_branch_or_on_detached_head() {
    for (branch, expected) in [
        (None, "/tmp/project"),
        (Some(JsString::from("detached")), "/tmp/project (detached)"),
    ] {
        let mut fixture = fixture(session_with_usage(0.0, 0.0, 0.0), None, Some(test_model(false))).await;
        let repo = tempfile::tempdir().expect("temporary repository");
        if branch.is_some() {
            std::fs::create_dir_all(repo.path().join(".git")).expect("git dir");
            std::fs::write(repo.path().join(".git/HEAD"), "abcdef1234567890\n").expect("detached HEAD");
        }
        fixture.footer_data = Arc::new(FooterDataProvider::with_git_runner(
            JsString::from(repo.path().to_str().expect("fixture path must be UTF-8")),
            Arc::new(FixedGit(branch.clone())),
        ));
        let footer = create_default_footer_component(DefaultFooterComponentInput {
            ctx: fixture.harness.context(),
            footer_data: Arc::clone(&fixture.footer_data),
            get_agent_counts: None,
            get_selected_agent: None,
            get_pull_request: Some(Arc::new(|| {
                Some(PullRequest {
                    number: 41_208,
                    url: "https://github.com/earendil-works/pi/pull/41208".into(),
                    state: PullRequestState::Open,
                    checks: PullRequestChecks {
                        passed: 4,
                        running: 1,
                        failed: 0,
                    },
                })
            })),
            get_reply_speed: None,
            theme: current_theme_if_initialized().expect("theme").into(),
        });
        let line = strip_ansi(&footer.render(160)[0]);
        assert_eq!(line, JsString::from(expected));
    }
}

#[tokio::test]
async fn hides_pull_request_for_session_override() {
    let fixture = fixture(session_with_usage(0.0, 0.0, 0.0), None, Some(test_model(false))).await;
    let footer = create_default_footer_component(DefaultFooterComponentInput {
        ctx: fixture.harness.context(),
        footer_data: Arc::clone(&fixture.footer_data),
        get_agent_counts: None,
        get_selected_agent: None,
        get_pull_request: Some(Arc::new(|| {
            Some(PullRequest {
                number: 41_208,
                url: "https://github.com/earendil-works/pi/pull/41208".into(),
                state: PullRequestState::Open,
                checks: PullRequestChecks {
                    passed: 4,
                    running: 1,
                    failed: 0,
                },
            })
        })),
        get_reply_speed: None,
        theme: current_theme_if_initialized().expect("theme").into(),
    });
    fixture.footer_data.set_session_override(FooterSessionOverride {
        cwd: JsString::from("/tmp/child"),
        session_manager: None,
        model: Some(test_model(false)),
        thinking_level: JsString::from("off"),
        context_usage: None,
    });

    let line = strip_ansi(&footer.render(160)[0]);
    assert_eq!(line, JsString::from("/tmp/child"));
}

#[tokio::test]
async fn reply_speed_is_shown_for_this_runtime_but_not_for_an_overridden_session() {
    let fixture = fixture(
        session_with_usage(0.0, 0.0, 0.0),
        Some(ContextUsage {
            tokens: None,
            context_window: 272_000.0,
            percent: Some(60.9),
        }),
        Some(test_model(false)),
    )
    .await;
    let footer = create_default_footer_component(DefaultFooterComponentInput {
        ctx: fixture.harness.context(),
        footer_data: Arc::clone(&fixture.footer_data),
        get_agent_counts: None,
        get_selected_agent: None,
        get_pull_request: None,
        get_reply_speed: Some(Arc::new(|| Some(42.4))),
        theme: current_theme_if_initialized().expect("theme").into(),
    });
    let stats = strip_ansi(&footer.render(160)[1]);
    assert!(stats.contains("42 tok/s"), "{stats:?}");

    fixture.footer_data.set_session_override(FooterSessionOverride {
        cwd: "/tmp/child".into(),
        session_manager: None,
        model: Some(test_model(false)),
        thinking_level: "off".into(),
        context_usage: Some(pi_coding_agent::core::footer_data_provider::ContextUsage {
            tokens: None,
            context_window: 100_000.0,
            percent: Some(25.0),
        }),
    });
    let child_stats = strip_ansi(&footer.render(160)[1]);
    assert!(!child_stats.contains("tok/s"), "{child_stats:?}");
}

/// QA r146 EEF-4: a stat that does not fit whole is dropped, never cut to a fragment such as `ctx 0....`.
#[tokio::test]
async fn narrow_footer_drops_stats_that_do_not_fit_whole() {
    let fixture = fixture(
        session_with_usage(0.0, 0.0, 9.389),
        Some(ContextUsage {
            tokens: Some(1.0),
            context_window: 272_000.0,
            percent: Some(60.9),
        }),
        Some(test_model(false)),
    )
    .await;
    let footer = component(
        &fixture,
        Some(DefaultFooterAgentLifecycleCounts {
            running: 6,
            waiting_for_input: 0,
            steering_pending: 0,
            background_jobs: 0,
        }),
    );
    let whole_prefixes = [
        "",
        "agents 6",
        "agents 6 cost $9.39",
        "agents 6 cost $9.39 ctx 60.9%/272k",
    ];
    for width in 10..=60 {
        let line = footer.render(width)[1].clone();
        assert!(visible_width(&line) <= width, "{width}: {line:?}");
        let text = strip_ansi(&line).to_utf8().expect("UTF-8 stats");
        let left = text.strip_suffix("reasoner").expect("model label").trim();
        assert!(whole_prefixes.contains(&left), "{width}: {text:?}");
    }
    let widest_stats = |width: usize| strip_ansi(&footer.render(width)[1]).to_utf8().unwrap();
    assert_eq!(widest_stats(29).trim_end(), "agents 6 cost $9.39  reasoner");
    assert_eq!(widest_stats(28), format!("agents 6{}reasoner", " ".repeat(12)));
}

#[tokio::test]
async fn drops_provider_prefix_before_truncating_the_left_stats_line() {
    let model = test_model(false);
    let provider = model.provider.clone();
    let model_id = model.id.clone();
    let fixture = fixture(
        session_with_usage(0.0, 0.0, 9.389),
        Some(ContextUsage {
            tokens: None,
            context_window: 272_000.0,
            percent: Some(60.9),
        }),
        Some(model),
    )
    .await;
    fixture.footer_data.set_available_provider_count(2.0);
    let footer = component(&fixture, None);
    let wide = strip_ansi(&footer.render(60)[1]);
    assert!(
        wide.to_utf8()
            .expect("UTF-8 stats")
            .contains(&format!("({provider}) {model_id}"))
    );
    assert!(wide.contains("cost $9.39 ctx 60.9%/272k"));

    let narrow = strip_ansi(&footer.render(38)[1]);
    assert!(narrow.contains("cost $9.39 ctx 60.9%/272k"));
    assert!(narrow.contains(&model_id));
    assert!(
        !narrow
            .to_utf8()
            .expect("UTF-8 stats")
            .contains(&format!("({provider})"))
    );
    assert!(visible_width(&narrow) <= 38);
}

#[tokio::test]
async fn cached_cost_tracks_appends_and_branch_moves_in_a_large_session() {
    let session = Arc::new(Mutex::new(
        SessionManager::in_memory(Some(&JsString::from("/tmp/project")), None).expect("session"),
    ));
    {
        let mut session = session.lock().unwrap();
        for _ in 0..20_000 {
            session
                .append_message(pi_agent_core::agent::AgentMessage::User(pi_ai::types::UserMessage {
                    role: pi_ai::types::UserRole::Tag,
                    content: pi_ai::types::UserContent::Text(JsString::from("continue")),
                    input_source: None,
                    provider_native: None,
                    timestamp: 0.0,
                }))
                .expect("append user message");
            session
                .append_message(assistant_message(10.0, 1.0, 0.01))
                .expect("append initial reply");
        }
    }
    let branch_point = session.lock().unwrap().get_leaf_id().cloned().expect("branch point");
    let runtime = create_extension_runtime();
    let mut options = HarnessOptions::new("/tmp/project");
    options.session_manager = Arc::clone(&session);
    options.context_usage = Some(ContextUsage {
        tokens: None,
        context_window: 272_000.0,
        percent: Some(60.9),
    });
    options.model = Some(test_model(false));
    let harness = Harness::new(Vec::new(), runtime, options).await;
    let footer_data = Arc::new(FooterDataProvider::with_git_runner(
        JsString::from(git_fixture_dir().to_str().expect("fixture path must be UTF-8")),
        Arc::new(StubGit),
    ));
    let footer = create_default_footer_component(DefaultFooterComponentInput {
        ctx: harness.context(),
        footer_data,
        get_agent_counts: None,
        get_selected_agent: None,
        get_pull_request: None,
        get_reply_speed: None,
        theme: current_theme_if_initialized().expect("theme").into(),
    });
    let stats = || strip_ansi(&footer.render(200)[1]);

    // The first render scans all 40k entries; cached renders must not. Comparing
    // against that scan keeps the bound independent of host load.
    let started = Instant::now();
    assert!(stats().contains("cost $200.00"));
    let full_scan = started.elapsed();
    let started = Instant::now();
    for _ in 0..100 {
        stats();
    }
    assert!(
        started.elapsed() < full_scan * 20,
        "100 cached renders took {:?}; one full scan took {full_scan:?}",
        started.elapsed()
    );

    session
        .lock()
        .unwrap()
        .append_message(assistant_message(5_000.0, 2_000.0, 1.0))
        .expect("append second reply");
    assert!(stats().contains("cost $201.00"));

    let mut session = session.lock().unwrap();
    session.branch(&branch_point).expect("move to branch point");
    session
        .append_message(assistant_message(1_000.0, 0.0, 0.5))
        .expect("append branch reply");
    drop(session);
    assert!(stats().contains("cost $201.50"));
}
