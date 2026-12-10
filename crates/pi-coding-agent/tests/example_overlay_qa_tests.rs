#[path = "../examples/extensions/entry_renderer.rs"]
mod entry_renderer;
#[path = "../examples/extensions/input_transform.rs"]
pub mod input_transform;
#[path = "../examples/extensions/message_renderer.rs"]
mod message_renderer;
#[path = "../examples/extensions/overlay_qa_tests.rs"]
mod overlay_qa_tests;
use crate::shared_extensions as support;
use crate::shared_ui_thread as ui_thread;

use futures_util::FutureExt;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::core::keybindings::KeybindingsManager;
use pi_coding_agent::modes::interactive::theme::{ColorMode, ColorValue, Theme};
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    sync::{Arc, Mutex},
};

struct Panel {
    component: Box<dyn ExtensionUiComponent>,
    options: ExtensionUiOverlayOptions,
    hidden: Cell<bool>,
    focused: Cell<bool>,
}
thread_local! {static REQUESTS:Cell<usize>=const {Cell::new(0)};}
thread_local! {static PANELS:RefCell<Vec<Rc<Panel>>>=const {RefCell::new(Vec::new())};}
struct Handle(Rc<Panel>);
impl ExtensionUiOverlayHandle for Handle {
    fn hide(&self) {
        self.0.hidden.set(true);
        self.unfocus();
    }
    fn set_hidden(&self, hidden: bool) {
        self.0.hidden.set(hidden);
    }
    fn is_hidden(&self) -> bool {
        self.0.hidden.get()
    }
    fn focus(&self) {
        PANELS.with(|ps| {
            for p in ps.borrow().iter() {
                p.focused.set(false);
                p.component.set_focused(false);
            }
        });
        self.0.focused.set(true);
        self.0.component.set_focused(true);
    }
    fn unfocus(&self) {
        self.0.focused.set(false);
        self.0.component.set_focused(false);
    }
    fn unfocus_to(&self, _: Option<pi_tui::tui::ComponentRef>) {
        panic!("fixture does not exercise explicit focus targets")
    }
    fn is_focused(&self) -> bool {
        self.0.focused.get()
    }
}
struct MainHandle(Arc<Mutex<Vec<Value>>>, bool);
impl ExtensionUiOverlayHandle for MainHandle {
    fn hide(&self) {}
    fn set_hidden(&self, hidden: bool) {
        self.0
            .lock()
            .unwrap()
            .push(json!([if self.1 { "hiddenClone" } else { "hidden" }, hidden]));
    }
    fn is_hidden(&self) -> bool {
        false
    }
    fn focus(&self) {}
    fn unfocus(&self) {}
    fn unfocus_to(&self, _: Option<pi_tui::tui::ComponentRef>) {
        panic!("fixture does not exercise explicit focus targets")
    }
    fn is_focused(&self) -> bool {
        true
    }
}
struct Terminal;
impl ExtensionUiTuiBackend for Terminal {
    fn request_component_render(&self, _identity: usize) {}
    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        panic!("no editors")
    }
    fn request_render(&self) {
        REQUESTS.with(|count| count.set(count.get() + 1));
    }
    fn request_render_force(&self) {
        panic!("no forced redraw")
    }
    fn stop(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        panic!("no terminal release")
    }
    fn start(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        panic!("no terminal start")
    }
    fn terminal_rows(&self) -> usize {
        40
    }
    fn terminal_columns(&self) -> usize {
        120
    }

    fn show_overlay(
        &self,
        component: Box<dyn ExtensionUiComponent>,
        options: Option<ExtensionUiOverlayOptions>,
    ) -> Rc<dyn ExtensionUiOverlayHandle> {
        let panel = Rc::new(Panel {
            component,
            options: options.unwrap_or_default(),
            hidden: Cell::new(false),
            focused: Cell::new(false),
        });
        PANELS.with(|ps| ps.borrow_mut().push(panel.clone()));
        Rc::new(Handle(panel))
    }
}
fn theme() -> Arc<Theme> {
    let roles = [
        "accent",
        "dim",
        "muted",
        "text",
        "success",
        "error",
        "warning",
        "toolTitle",
        "borderMuted",
        "border",
        "selectedBg",
    ];
    Arc::new(
        Theme::new(
            &roles
                .into_iter()
                .enumerate()
                .map(|(i, r)| {
                    (
                        JsString::from(r),
                        ColorValue::Text(JsString::from(format!("#{:02x}2020", 50 + i))),
                    )
                })
                .collect::<Vec<_>>(),
            &[("customMessageBg".into(), ColorValue::Text("#502020".into()))],
            ColorMode::Truecolor,
            None,
            None,
        )
        .unwrap(),
    )
}
fn insert_present<T: serde::Serialize>(object: &mut Value, key: &str, value: Option<T>) {
    if let Some(value) = value {
        object[key] = json!(value);
    }
}
fn anchor_name(anchor: pi_tui::tui::OverlayAnchor) -> &'static str {
    use pi_tui::tui::OverlayAnchor;
    match anchor {
        OverlayAnchor::Center => "center",
        OverlayAnchor::TopLeft => "top-left",
        OverlayAnchor::TopCenter => "top-center",
        OverlayAnchor::TopRight => "top-right",
        OverlayAnchor::LeftCenter => "left-center",
        OverlayAnchor::RightCenter => "right-center",
        OverlayAnchor::BottomLeft => "bottom-left",
        OverlayAnchor::BottomCenter => "bottom-center",
        OverlayAnchor::BottomRight => "bottom-right",
    }
}
fn options(o: ExtensionUiOverlayOptions) -> Value {
    use pi_tui::tui::SizeValue;
    fn size(v: SizeValue) -> Value {
        match v {
            SizeValue::Absolute(n) => json!(n as i64),
            SizeValue::Percent(n) => json!(format!("{n}%")),
        }
    }
    let mut value = json!({});
    for (key, v) in [
        ("width", o.width),
        ("maxHeight", o.max_height),
        ("row", o.row),
        ("col", o.col),
    ] {
        if let Some(v) = v {
            value[key] = size(v);
        }
    }
    for (key, v) in [
        ("minWidth", o.min_width),
        ("offsetX", o.offset_x),
        ("offsetY", o.offset_y),
    ] {
        insert_present(&mut value, key, v);
    }
    if let Some(anchor) = o.anchor {
        value["anchor"] = json!(anchor_name(anchor));
    }
    if let Some(m) = o.margin {
        let mut margin = json!({});
        for (key, v) in [
            ("top", m.top),
            ("right", m.right),
            ("bottom", m.bottom),
            ("left", m.left),
        ] {
            insert_present(&mut margin, key, v);
        }
        value["margin"] = margin;
    }
    if let Some(visible) = o.visible {
        value["visible"] = json!([visible(99, 40), visible(100, 40)]);
    }
    if o.non_capturing {
        value["nonCapturing"] = json!(true);
    }
    value
}
fn frames(component: &dyn ExtensionUiComponent, width: usize, raw_units: bool) -> Value {
    let encode = |lines: Vec<JsString>| {
        if raw_units {
            json!(lines.iter().map(JsString::units).collect::<Vec<_>>())
        } else {
            json!(lines)
        }
    };
    let panels = PANELS.with(|ps| ps.borrow().clone());
    json!(["frames",encode(component.render(width)),panels.iter().map(|p|json!({"options":options(p.options.clone()),"hidden":p.hidden.get(),"lines":encode(p.component.render(match p.options.width {Some(pi_tui::tui::SizeValue::Absolute(w))=>w as usize,_=>34}))})).collect::<Vec<_>>()])
}
struct Ui {
    scripts: Mutex<VecDeque<Value>>,
    calls: Arc<Mutex<Vec<Value>>>,
    mount_clock: Option<tokio::time::Instant>,
}
impl ExtensionUiContext for Ui {
    fn set_editor_text(&self, text: &JsString) -> Result<(), pi_ai::request::CallbackError> {
        self.calls.lock().unwrap().push(json!(["editorText", text]));
        Ok(())
    }
    fn notify(
        &self,
        message: &JsString,
        level: Option<NotifyType>,
    ) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        self.calls.lock().unwrap().push(json!(["notify", message, level]));
        Ok(())
    }
    fn custom<'a>(
        &'a self,
        factory: ExtensionUiCustomFactory,
        opts: Option<ExtensionUiCustomOptions>,
    ) -> BoxFuture<'a, Result<Option<JsValue>, pi_js_compat::callback_error::CallbackError>> {
        let script = self.scripts.lock().unwrap().pop_front().unwrap_or(json!({}));
        let delay = script["delay"].as_u64().unwrap_or(0);
        let calls = self.calls.clone();
        if let Some(started) = self.mount_clock {
            let value = mount_stack_overlay(&factory, started, &calls);
            return Box::pin(async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                Ok(value)
            });
        }
        let work = ui_thread::run(move || {
            Box::pin(async move {
                PANELS.with(|ps| ps.borrow_mut().clear());
                REQUESTS.with(|count| count.set(0));
                let result = Rc::new(RefCell::new(None));
                let saved = result.clone();
                let done_count = Rc::new(Cell::new(0));
                let count = done_count.clone();
                let done = ExtensionUiDone::new(Rc::new(move |v| {
                    count.set(count.get() + 1);
                    *saved.borrow_mut() = Some(v);
                }));
                let component = factory(
                    ExtensionUiFactoryContext {
                        tui: ExtensionUiTui::new(Arc::new(Terminal)),
                        theme: theme().into(),
                        keybindings: KeybindingsManager::new(Vec::new(), None),
                    },
                    done,
                )
                .unwrap()
                .await
                .unwrap();
                component.set_focused(true);
                component.on_overlay_handle(Rc::new(MainHandle(calls.clone(), false)));
                let cloned = script["clone"].as_bool().unwrap_or(false).then(|| {
                    let cloned = factory(
                        ExtensionUiFactoryContext {
                            tui: ExtensionUiTui::new(Arc::new(Terminal)),
                            theme: theme().into(),
                            keybindings: KeybindingsManager::new(Vec::new(), None),
                        },
                        ExtensionUiDone::new(Rc::new(|_| {})),
                    )
                    .unwrap()
                    .now_or_never()
                    .expect("clone factory resolves immediately")
                    .unwrap();
                    cloned.on_overlay_handle(Rc::new(MainHandle(calls.clone(), true)));
                    cloned
                });
                if script["rawPanelProbe"] == true {
                    assert_raw_panel_input();
                    component.dispose();
                    PANELS.with(|ps| ps.borrow_mut().clear());
                    return Ok(None);
                }
                let opts = opts.unwrap();
                assert_eq!(opts.overlay, Some(true));
                calls
                    .lock()
                    .unwrap()
                    .push(json!(["options", options(opts.overlay_options.unwrap()())]));
                let width = script["width"].as_u64().unwrap_or(60) as usize;
                calls
                    .lock()
                    .unwrap()
                    .push(frames(component.as_ref(), width, script["rawUnitArrays"] == true));
                tokio::task::yield_now().await;
                drive_overlay_script(component.as_ref(), &script, width, &calls).await;
                component.invalidate();
                component.dispose();
                if let Some(cloned) = cloned {
                    cloned.dispose();
                }
                calls
                    .lock()
                    .unwrap()
                    .push(json!(["requests", REQUESTS.with(Cell::get)]));
                let result = result.borrow().clone();
                calls.lock().unwrap().push(json!([
                    "done",
                    result.is_some(),
                    result.clone().flatten(),
                    done_count.get()
                ]));
                PANELS.with(|ps| ps.borrow_mut().clear());
                Ok(result.flatten())
            })
        });
        Box::pin(async move {
            let result = work.await;
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            result
        })
    }
}
fn assert_raw_panel_input() {
    let panel = PANELS.with(|ps| ps.borrow()[0].clone());
    for unit in [0xd800, 0xdc00] {
        let raw = JsString::from_utf16(vec![unit]);
        panel.component.handle_input(&raw);
        let frame = JsString::join(panel.component.render(35), "\n");
        assert!(frame.contains(&raw), "typed unit lost in panel frame: {frame:?}");
        assert!(!frame.contains("\u{fffd}"), "typed unit replaced: {frame:?}");
        panel.component.handle_input(&JsString::from("\x7f"));
        let frame = JsString::join(panel.component.render(35), "\n");
        assert!(!frame.contains(&raw), "backspace retained typed unit: {frame:?}");
    }
}

fn mount_stack_overlay(
    factory: &ExtensionUiCustomFactory,
    started: tokio::time::Instant,
    calls: &Arc<Mutex<Vec<Value>>>,
) -> Option<JsValue> {
    calls
        .lock()
        .unwrap()
        .push(json!(["mount", started.elapsed().as_millis()]));
    let value = Rc::new(RefCell::new(None));
    let saved = value.clone();
    let component = factory(
        ExtensionUiFactoryContext {
            tui: ExtensionUiTui::new(Arc::new(Terminal)),
            theme: theme().into(),
            keybindings: KeybindingsManager::new(Vec::new(), None),
        },
        ExtensionUiDone::new(Rc::new(move |result| *saved.borrow_mut() = result)),
    )
    .unwrap()
    .now_or_never()
    .expect("stack factory resolves immediately")
    .unwrap();
    component.handle_input(&JsString::from("\r"));
    component.dispose();
    value.borrow().clone()
}

async fn drive_overlay_script(
    component: &dyn ExtensionUiComponent,
    script: &Value,
    width: usize,
    calls: &Arc<Mutex<Vec<Value>>>,
) {
    for step in script["steps"].as_array().into_iter().flatten() {
        apply_process_step(component, step, width).await;
        if let Some(text) = step["waitFor"].as_str() {
            wait_for_frame_text(component, width, text).await;
        }
        if step["dispose"] == true {
            component.dispose();
            if step["reap"] == true {
                wait_for_process_exit().await;
            }
        }

        if let Some(ms) = step["ms"].as_u64() {
            advance_clock_ms(ms).await;
        }
        if let Some(key) = step_input(step) {
            deliver_step_input(component, step, &key);
        }
        tokio::task::yield_now().await;
        calls.lock().unwrap().push(frames(
            component,
            step["width"].as_u64().unwrap_or(width as u64) as usize,
            script["rawUnitArrays"] == true,
        ));
    }
}

async fn apply_process_step(component: &dyn ExtensionUiComponent, step: &Value, width: usize) {
    if step["ready"] == true {
        wait_for_process_ready().await;
    }
    if let Some(event) = step.get("proc") {
        use std::io::Write;
        let path = pi_js_compat::process_env::get("OVERLAY_QA_CONTROL").unwrap();
        let mut control = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(control, "{event}").unwrap();
    }
    if step["exited"] == true {
        wait_for_process_exit().await;
        tokio::task::yield_now().await;
    }
    if step["running"] == true {
        let frame = JsString::join(component.render(width), "\n");
        assert!(
            frame.contains("● Running"),
            "exit must not finish before stdio closes: {frame:?}"
        );
        assert!(!frame.contains("✓ Done"));
    }
    if step["releaseTail"] == true {
        let path = pi_js_compat::process_env::get("OVERLAY_QA_CONTROL").unwrap();
        std::fs::write(format!("{path}.release"), "release").unwrap();
    }
}

async fn wait_for_frame_text(component: &dyn ExtensionUiComponent, width: usize, text: &str) {
    let mut ready = false;
    for _ in 0..2000 {
        if JsString::join(component.render(width), "\n").contains(text) {
            ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
        tokio::task::yield_now().await;
    }
    assert!(ready, "process frame never contained {text}");
}

async fn advance_clock_ms(ms: u64) {
    for _ in 0..ms {
        tokio::time::advance(std::time::Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
    }
}

fn step_input(step: &Value) -> Option<JsString> {
    step["key"].as_str().map(JsString::from).or_else(|| {
        step["units"]
            .as_array()
            .map(|units| JsString::from_utf16(units.iter().map(|u| u.as_u64().unwrap() as u16).collect::<Vec<_>>()))
    })
}

fn deliver_step_input(component: &dyn ExtensionUiComponent, step: &Value, key: &JsString) {
    if let Some(index) = step["panel"].as_u64() {
        let p = PANELS.with(|ps| ps.borrow()[index as usize].clone());
        p.component.handle_input(key);
    } else {
        component.handle_input(key);
    }
}

async fn native(request: &Value) -> Value {
    if request["command"] == "overlay-overflow"
        && let Some(control) = pi_js_compat::process_env::get("OVERLAY_QA_CONTROL")
    {
        std::fs::write(&control, "").unwrap();
        let _ = std::fs::remove_file(format!("{control}.pid"));
        let release = format!("{control}.release");
        if std::path::Path::new(&release).exists() {
            std::fs::remove_file(release).unwrap();
        }
    }
    let runtime = create_extension_runtime();
    let mut registry = ExtensionRegistry::new();
    registry.register(
        "<example:overlay-qa-tests>",
        Arc::new(|api| {
            let result = overlay_qa_tests::overlay_qa_tests_extension(api);
            Box::pin(async move { result })
        }),
    );
    let extension = load_extension_from_factory(
        registry
            .get(&JsString::from("<example:overlay-qa-tests>"))
            .unwrap()
            .clone(),
        &JsString::from("/fixture"),
        support::event_bus(),
        runtime.clone(),
        &JsString::from("<example:overlay-qa-tests>"),
    )
    .await
    .unwrap();
    let commands = extension
        .read()
        .commands
        .iter()
        .map(|(name, c)| json!([name, c.description]))
        .collect::<Vec<_>>();
    let mut runner = support::runner_for(vec![extension], "/fixture", runtime, support::model_registry().await);
    runner
        .bind_core(support::actions(), support::context_actions(), None)
        .unwrap();
    let ui = Arc::new(Ui {
        scripts: Mutex::new(request["scripts"].as_array().unwrap().iter().cloned().collect()),
        calls: Arc::new(Mutex::new(Vec::new())),
        mount_clock: (request["mountClock"] == true).then(tokio::time::Instant::now),
    });
    runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
    let command = runner.get_command(request["command"].as_str().unwrap()).unwrap();
    (command.handler)(JsString::default(), runner.create_command_context())
        .await
        .unwrap();
    json!({"commands":commands,"calls":ui.calls.lock().unwrap().clone()})
}

async fn wait_for_process_ready() {
    let control = pi_js_compat::process_env::get("OVERLAY_QA_CONTROL").unwrap();
    for _ in 0..2000 {
        if std::fs::read_to_string(format!("{control}.pid")).is_ok_and(|s| !s.is_empty()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
        tokio::task::yield_now().await;
    }
    panic!("fixture process did not start");
}
async fn wait_for_process_exit() {
    let control = pi_js_compat::process_env::get("OVERLAY_QA_CONTROL").unwrap();
    let pid = std::fs::read_to_string(format!("{control}.pid")).unwrap();
    for _ in 0..2000 {
        if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
        tokio::task::yield_now().await;
    }
    panic!("fixture process {pid} was not reaped after dispose");
}
fn normalize_timestamps(value: &mut Value) {
    match value {
        Value::String(s) => {
            let pattern = regex::Regex::new(r"\[\d{1,2}:\d{2}:\d{2} [AP]M\]").unwrap();
            if pattern.is_match(s) {
                let short_hour = regex::Regex::new(r"\[(\d):(\d{2}:\d{2} [AP]M)\]").unwrap();
                if short_hour.is_match(s) {
                    let padding = regex::Regex::new(" (\x1b\\[[0-9;]*m│\x1b\\[39m)$").unwrap();
                    assert!(padding.is_match(s), "one-digit timestamp needs one padding space: {s}");
                    *s = short_hour.replace_all(s, "[0$1:$2]").into_owned();
                    *s = padding.replace(s, "$1").into_owned();
                }
                *s = pattern.replace_all(s, "[<local-time>]").into_owned();
            }
        }
        Value::Array(items) => {
            for item in items {
                normalize_timestamps(item);
            }
        }
        Value::Object(items) => {
            for item in items.values_mut() {
                normalize_timestamps(item);
            }
        }
        _ => {}
    }
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/ui_thread.rs"]
pub mod shared_ui_thread;

#[tokio::test]
async fn example_date_displays_preserve_local_time_clip() {
    const CHILD: &str = "PI_DATE_EXAMPLES_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "example_date_displays_preserve_local_time_clip"])
            .env(CHILD, "1")
            .env("TZ", "UTC")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let runtime = create_extension_runtime();
    let factory: ExtensionFactory = Arc::new(|api| {
        let result = message_renderer::message_renderer_extension(api)
            .and_then(|_| entry_renderer::entry_renderer_extension(api))
            .and_then(|_| input_transform::register_with_clock(api, Arc::new(|| 46_802_999)));
        Box::pin(async move { result })
    });
    let extension = load_extension_from_factory(
        factory,
        &"/fixture".into(),
        support::event_bus(),
        runtime.clone(),
        &"<date-example>".into(),
    )
    .await
    .unwrap();
    let mut runner = support::runner_for(vec![extension], "/fixture", runtime, support::model_registry().await);
    runner
        .bind_core(support::actions(), support::context_actions(), None)
        .unwrap();
    let ui = Arc::new(Ui {
        scripts: Mutex::new(VecDeque::new()),
        calls: Arc::new(Mutex::new(vec![])),
        mount_clock: None,
    });
    runner.set_ui_context(Some(ui.clone()), ExtensionMode::Tui);
    runner
        .emit_input(&"time".into(), None, InputSource::Interactive, None)
        .await;
    assert_eq!(
        *ui.calls.lock().unwrap(),
        [json!(["notify", "1/1/1970, 1:00:02 PM", "info"])]
    );
    assert_example_renderer_dates(&runner);
}

fn assert_example_renderer_dates(runner: &ExtensionRunner) {
    use pi_coding_agent::core::session_manager::CustomEntry;
    let message_renderer = runner.get_message_renderer("status-update").unwrap();
    let entry_renderer = runner.get_entry_renderer("status-card").unwrap();
    let theme = theme();
    for (time, clock, full) in [
        (-0.5, "12:00:00 AM", "1/1/1970, 12:00:00 AM"),
        (46_802_999.9, "1:00:02 PM", "1/1/1970, 1:00:02 PM"),
        (9e15, "Invalid Date", "Invalid Date"),
    ] {
        let message = CustomMessageValue {
            custom_type: "status-update".into(),
            content: CustomMessageContent::Text("message".into()),
            display: true,
            details: Some(pi_js_compat::js_json!({"timestamp": time})),
            timestamp: 0.0,
        };
        let rendered = message_renderer(&message, &MessageRenderOptions { expanded: true }, &theme).unwrap();
        let text = pi_tui::utils::strip_terminal_sequences(JsString::join(rendered.borrow_mut().render(80), "\n"));
        assert!(text.contains(format!("at {clock}")), "{text:?}");
        let entry = CustomEntry {
            custom_type: "status-card".into(),
            data: Some(pi_js_compat::js_json!({"message":"message","timestamp":time})),
            id: "entry".into(),
            parent_id: None,
            timestamp: "1970-01-01T00:00:00.000Z".into(),
        };
        let options = EntryRenderOptions {
            expanded: true,
            session_id: "probe".into(),
            request_render: Rc::new(|| Ok(true)),
            register_cleanup: Rc::new(|_| {}),
        };
        let rendered = entry_renderer(&entry, &options, &theme).unwrap();
        let text = pi_tui::utils::strip_terminal_sequences(JsString::join(rendered.borrow_mut().render(80), "\n"));
        assert!(text.contains(full), "{text:?}");
    }
}

#[path = "example_overlay_qa_tests/part_1.rs"]
mod part_1;
