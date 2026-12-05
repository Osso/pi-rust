use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use pi_agent_core::AgentToolResult;
use pi_ai::request::BoxFuture;
use pi_coding_agent::cli::list_extensions::{format_extension_inventory, list_extensions};
use pi_coding_agent::core::event_bus::EventBusController;
use pi_coding_agent::core::extensions::types::{
    Extension, ExtensionContext, HandlerError, SessionStartEvent, ToolDefinition,
};
use pi_coding_agent::core::extensions::{ExtensionFactory, create_extension_runtime, load_extension_from_factory};
use pi_js_compat::js_json::JsString;
use serde_json::json;

fn text(value: &JsString) -> String {
    value.to_utf8().expect("oracle fixtures are well-formed")
}

struct ExtensionSpec {
    path: &'static str,
    source: &'static str,
    scope: &'static str,
    commands: usize,
    tools: usize,
    handlers: usize,
}

async fn build_extension(spec: &ExtensionSpec) -> Extension {
    let runtime = create_extension_runtime();
    let setup = Mutex::new(Some((spec.commands, spec.tools, spec.handlers)));
    let factory: ExtensionFactory = Arc::new(move |api| {
        let (commands, tools, handlers) = setup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .expect("extension setup runs once");
        for index in 0..commands {
            api.register_command(
                format!("command{index}"),
                None,
                None,
                Arc::new(|_args, _ctx| Box::pin(async { Ok(()) })),
            )
            .unwrap();
        }
        for index in 0..tools {
            api.register_tool(tool_definition(&format!("tool{index}"))).unwrap();
        }
        for _ in 0..handlers {
            api.on_session_start(|_event: SessionStartEvent, _ctx: ExtensionContext| {
                Box::pin(async { Ok(None) }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
            })
            .unwrap();
        }
        Box::pin(async { Ok(()) })
    });
    let extension = load_extension_from_factory(
        factory,
        &JsString::from("/tmp"),
        Arc::new(EventBusController::new()),
        runtime,
        &JsString::from(spec.path),
    )
    .await
    .expect("extension factory succeeds");
    extension.read().source_info.scope = match spec.scope {
        "user" => pi_coding_agent::core::source_info::SourceScope::User,
        "project" => pi_coding_agent::core::source_info::SourceScope::Project,
        "temporary" => pi_coding_agent::core::source_info::SourceScope::Temporary,
        other => panic!("unknown scope {other}"),
    };
    extension.read().source_info.source = spec.source.into();
    extension
}

fn tool_definition(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        label: name.into(),
        description: name.into(),
        prompt_snippet: None,
        prompt_guidelines: None,
        approval_required: None,
        approval_kind: None,
        parameters: json!({"type": "object"}),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: Arc::new(|_id, _params, _signal, _on_update, _ctx| {
            Box::pin(async {
                Ok(AgentToolResult {
                    content: Vec::new(),
                    details: None,
                    is_error: None,
                    terminate: None,
                })
            })
        }),
        render_call: None,
        render_result: None,
    }
}

#[tokio::test]
async fn list_extensions_appends_the_console_log_newline() {
    let spec = ExtensionSpec {
        path: "/ext/read.ts",
        source: "builtin",
        scope: "user",
        commands: 1,
        tools: 0,
        handlers: 0,
    };
    let extension = build_extension(&spec).await;
    let extensions = vec![extension];
    assert_eq!(
        list_extensions(&extensions),
        format_extension_inventory(&extensions) + "\n"
    );
}

#[tokio::test]
async fn inventory_counts_distinct_model_request_events() {
    fn ignore_event<E>(_event: E, _ctx: ExtensionContext) -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
        Box::pin(async { Ok(None) })
    }

    let factory: ExtensionFactory = Arc::new(|api| {
        api.on_model_request_start(ignore_event).unwrap();
        api.on_model_request_start(ignore_event).unwrap();
        api.on_model_request_end(ignore_event).unwrap();
        Box::pin(async { Ok(()) })
    });
    let extension = load_extension_from_factory(
        factory,
        &"/tmp".into(),
        Arc::new(EventBusController::new()),
        create_extension_runtime(),
        &"<first-party:model-requests>".into(),
    )
    .await
    .expect("extension factory succeeds");

    assert_eq!(
        text(&list_extensions(&[extension])),
        concat!(
            "Loaded extensions (1)\n\n",
            "scope    source    extension       commands  tools  handlers\n",
            "-------  --------  --------------  --------  -----  --------\n",
            "runtime  built-in  model-requests  0         0      2\n",
        ),
    );
}

#[cfg(unix)]
#[tokio::test]
async fn inventory_escapes_tabs_after_selecting_the_display_label() {
    let mut extensions = Vec::new();
    for path in [
        "/e/日報\t.ts",
        r"/e/日報\t.ts",
        r"/e/notes\backup.ts",
        r"/e/notes\\t.ts",
        "/e/notes\\\t.ts",
        "/e/journal\t/lib/index.ts",
        r"/e/journal\t/lib/index.ts",
    ] {
        extensions.push(
            build_extension(&ExtensionSpec {
                path,
                source: "local",
                scope: "project",
                commands: 0,
                tools: 0,
                handlers: 0,
            })
            .await,
        );
    }

    assert_eq!(
        text(&format_extension_inventory(&extensions)),
        r"Loaded extensions (7)

scope    source  extension                   commands  tools  handlers
-------  ------  --------------------------  --------  -----  --------
project  local   /e/journal\t/lib/index.ts   0         0      0
project  local   /e/journal\\t/lib/index.ts  0         0      0
project  local   notes\\\t.ts                0         0      0
project  local   notes\\\\t.ts               0         0      0
project  local   notes\backup.ts             0         0      0
project  local   日報\t.ts                   0         0      0
project  local   日報\\t.ts                  0         0      0"
    );
}

#[tokio::test]
async fn inventory_preserves_duplicate_shared_extensions() {
    let extension = build_extension(&ExtensionSpec {
        path: "/ext/shared.ts",
        source: "local",
        scope: "project",
        commands: 2,
        tools: 3,
        handlers: 1,
    })
    .await;
    let (sender, receiver) = mpsc::sync_channel(1);
    // A deadlocked formatter must not prevent the test process from exiting.
    let formatter = std::thread::spawn(move || {
        let output = format_extension_inventory(&[extension.clone(), extension]);
        sender.send(output).expect("inventory receiver remains alive");
    });
    let output = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("formatting duplicate shared extensions must finish within five seconds");
    formatter.join().expect("inventory formatter completes");

    assert_eq!(
        text(&output),
        concat!(
            "Loaded extensions (2)\n\n",
            "scope    source  extension       commands  tools  handlers\n",
            "-------  ------  --------------  --------  -----  --------\n",
            "project  local   /ext/shared.ts  2         3      1\n",
            "project  local   /ext/shared.ts  2         3      1",
        ),
    );
}

#[test]
fn no_extensions_message() {
    assert!(format_extension_inventory(&[]) == *"Loaded extensions: none");
}

#[tokio::test]
async fn inventory_keeps_lone_surrogate_extension_basenames() {
    let extension = build_extension(&ExtensionSpec {
        path: "/ext/plain.ts",
        source: "user",
        scope: "user",
        commands: 0,
        tools: 0,
        handlers: 0,
    })
    .await;
    let mut path = JsString::from("/ext/");
    path.push_str(JsString::from_utf16(vec![0xD83D]));
    path.push_str(".ts");
    extension.read().path = path;

    let output = format_extension_inventory(&[extension]);

    let mut expected_label = JsString::from_utf16(vec![0xD83D]);
    expected_label.push_str(".ts");
    assert!(output.contains(expected_label));
}
