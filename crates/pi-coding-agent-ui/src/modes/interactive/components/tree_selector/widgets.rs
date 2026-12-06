//! Search line, help footer and label input shown with the tree.

use super::*;

/// Component that displays the current search query.
pub struct SearchLine {
    tree_list: Rc<RefCell<TreeList>>,
}

impl SearchLine {
    pub fn new(tree_list: Rc<RefCell<TreeList>>) -> Self {
        Self { tree_list }
    }
}

impl Component for SearchLine {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let query = self.tree_list.borrow().get_search_query().to_owned();
        if query.is_empty() {
            return vec![truncate(
                &js_format!(
                    "  {}",
                    with_theme(|theme| theme.fg(ThemeColor::Muted, "Type to search:"))
                ),
                width,
                "...",
            )];
        }
        vec![truncate(
            &js_format!(
                "  {} {}",
                with_theme(|theme| theme.fg(ThemeColor::Muted, "Type to search:")),
                with_theme(|theme| theme.fg(ThemeColor::Accent, &query))
            ),
            width,
            "...",
        )]
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {}
}

const TREE_HELP_ITEMS: [(&[&str], &str, bool); 7] = [
    (&["tui.select.up", "tui.select.down"], "move", false),
    (&["tui.editor.cursorLeft", "tui.editor.cursorRight"], "page", false),
    (&["app.tree.foldOrUp", "app.tree.unfoldOrDown"], "branch", false),
    (&["app.tree.editLabel"], "label", false),
    (&["app.tree.toggleLabelTimestamp"], "label time", false),
    (
        &[
            "app.tree.filter.default",
            "app.tree.filter.noTools",
            "app.tree.filter.userOnly",
            "app.tree.filter.labeledOnly",
            "app.tree.filter.all",
        ],
        "filters",
        true,
    ),
    (
        &["app.tree.filter.cycleForward", "app.tree.filter.cycleBackward"],
        "cycle",
        true,
    ),
];

fn help_replacement_pattern() -> &'static JsRegex {
    static PATTERN: OnceLock<JsRegex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        JsRegex::new(r"\bpageUp\b|\bpageDown\b|\bup\b|\bdown\b|\bleft\b|\bright\b").expect("static help regex")
    })
}

fn format_help_keys(keybindings: &[&str]) -> JsString {
    let manager = get_keybindings();
    let keys: Vec<JsString> = keybindings
        .iter()
        .filter_map(|binding| manager.get_keys(*binding).first().cloned())
        .collect();
    if keys.is_empty() {
        return JsString::default();
    }
    let text = format_key_text(compact_raw_keys(&keys), Default::default());
    help_replacement_pattern().replace_all_with(&text, |captures| {
        let matched = captures.get(0).expect("whole help-key match").text();
        for (key, replacement) in [
            ("pageUp", "pgup"),
            ("pageDown", "pgdn"),
            ("up", "↑"),
            ("down", "↓"),
            ("left", "←"),
            ("right", "→"),
        ] {
            if matched == key {
                return replacement.into();
            }
        }
        matched
    })
}

fn compact_raw_keys(keys: &[JsString]) -> JsString {
    if keys.len() == 1 {
        return keys[0].clone();
    }
    let parts: Vec<(JsString, JsString)> = keys
        .iter()
        .map(|key| match key.units().iter().rposition(|unit| *unit == 0x2b) {
            Some(index) => (key.slice(0, index + 1), key.slice(index + 1, key.len())),
            None => (JsString::default(), key.clone()),
        })
        .collect();
    let prefix = &parts[0].0;
    if !prefix.is_empty() && parts.iter().all(|part| &part.0 == prefix) {
        return js_format!("{}{}", prefix, JsString::join(parts.iter().map(|part| &part.1), "/"));
    }
    JsString::join(keys, "/")
}

/// Component that renders tree help as semantic rows with chunk-aware wrapping.
pub struct TreeHelp;

impl Component for TreeHelp {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let items: Vec<JsString> = TREE_HELP_ITEMS
            .iter()
            .map(|(keys, label, label_first)| {
                let text = format_help_keys(keys);
                if text.is_empty() {
                    JsString::from(*label)
                } else if *label_first {
                    js_format!("{} {}", label, text)
                } else {
                    js_format!("{} {}", text, label)
                }
            })
            .collect();

        let available_width = width.max(1);
        let indent = "  ";
        let separator = " · ";
        let mut lines: Vec<JsString> = Vec::new();
        let mut current_line = JsString::default();

        for item in items {
            let candidate = if current_line.is_empty() {
                let indented = js_format!("{}{}", indent, item);
                if visible_width(&indented) <= available_width {
                    indented
                } else {
                    item.clone()
                }
            } else {
                js_format!("{}{}{}", current_line, separator, item)
            };
            if current_line.is_empty() || visible_width(&candidate) <= available_width {
                current_line = candidate;
                continue;
            }

            lines.extend(wrap_text_with_ansi(current_line.trim_end(), available_width));
            let indented = js_format!("{}{}", indent, item);
            current_line = if visible_width(&indented) <= available_width {
                indented
            } else {
                item
            };
        }

        if !current_line.is_empty() {
            lines.extend(wrap_text_with_ansi(current_line.trim_end(), available_width));
        }

        lines
            .into_iter()
            .map(|line| with_theme(|theme| theme.fg(ThemeColor::Muted, &line)))
            .collect()
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {}
}

/// Label input component shown when editing a label.
pub struct LabelInput {
    input: Input,
    entry_id: JsString,
    pub on_submit: Option<LabelEditHandler>,
    pub on_cancel: Option<Rc<dyn Fn()>>,
    focused: bool,
}

impl LabelInput {
    pub fn new(entry_id: &JsString, current_label: Option<&JsString>) -> Self {
        let mut input = Input::new(InputOptions::default());
        if let Some(label) = current_label {
            input.set_value(label);
        }
        Self {
            input,
            entry_id: entry_id.to_owned(),
            on_submit: None,
            on_cancel: None,
            focused: false,
        }
    }

    pub fn input(&self) -> &Input {
        &self.input
    }
}

impl Component for LabelInput {
    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let mut lines = Vec::new();
        let indent = "  ";
        let available_width = width.saturating_sub(indent.len());
        lines.push(truncate(
            &js_format!(
                "{}{}",
                indent,
                with_theme(|theme| theme.fg(ThemeColor::Muted, "Label (empty to remove):"))
            ),
            width,
            "...",
        ));
        for line in self.input.render(available_width) {
            lines.push(truncate(&js_format!("{}{}", indent, line), width, "..."));
        }
        lines.push(truncate(
            &js_format!(
                "{}{}  {}",
                indent,
                key_hint("tui.select.confirm", "save"),
                key_hint("tui.select.cancel", "cancel")
            ),
            width,
            "...",
        ));
        lines
    }

    fn handle_input(&mut self, key_data: &JsString) {
        let keybindings = get_keybindings();
        if keybindings.matches(key_data, "tui.select.confirm") {
            let value = self.input.get_value().trim();
            let label = (!value.is_empty()).then_some(value);
            if let Some(on_submit) = &self.on_submit {
                on_submit(&self.entry_id, label.as_ref());
            }
        } else if keybindings.matches(key_data, "tui.select.cancel") {
            if let Some(on_cancel) = &self.on_cancel {
                on_cancel();
            }
        } else {
            self.input.handle_input(key_data);
        }
    }

    fn invalidate(&mut self) {}

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

impl Focusable for LabelInput {
    fn focused(&self) -> bool {
        self.focused
    }

    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.input.set_focused(focused);
    }
}

pub(super) type LabelInputHandle = Rc<RefCell<Option<Rc<RefCell<LabelInput>>>>>;

pub(super) fn hide_label_input(
    input: &LabelInputHandle,
    label_container: &Rc<RefCell<Container>>,
    tree_container: &Rc<RefCell<Container>>,
    tree_list: &Rc<RefCell<TreeList>>,
) {
    *input.borrow_mut() = None;
    label_container.borrow_mut().clear();
    tree_container.borrow_mut().clear();
    tree_container.borrow_mut().add_child(tree_list.clone());
}
