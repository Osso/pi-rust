//! Session selector header: scope, sort/filter hints, progress and status line.

use super::*;

/// Transient header status kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Error,
}

/// Transient header status message.
#[derive(Clone, Debug)]
pub struct StatusMessage {
    pub kind: StatusKind,
    pub message: JsString,
}

/// Header row with scope/sort/name state, hints, and transient status.
pub struct SessionSelectorHeader {
    scope: SessionScope,
    sort_mode: SortMode,
    name_filter: NameFilter,
    request_render: Rc<dyn Fn()>,
    loading: bool,
    load_progress: Option<(f64, f64)>,
    show_path: bool,
    confirming_delete_path: Option<JsString>,
    status_message: Option<StatusMessage>,
    status_deadline: Option<Instant>,
    show_rename_hint: bool,
}

impl SessionSelectorHeader {
    pub fn new(
        scope: SessionScope,
        sort_mode: SortMode,
        name_filter: NameFilter,
        request_render: Rc<dyn Fn()>,
    ) -> Self {
        Self {
            scope,
            sort_mode,
            name_filter,
            request_render,
            loading: false,
            load_progress: None,
            show_path: false,
            confirming_delete_path: None,
            status_message: None,
            status_deadline: None,
            show_rename_hint: false,
        }
    }

    pub fn set_scope(&mut self, scope: SessionScope) {
        self.scope = scope;
    }

    pub fn set_sort_mode(&mut self, sort_mode: SortMode) {
        self.sort_mode = sort_mode;
    }

    pub fn set_name_filter(&mut self, name_filter: NameFilter) {
        self.name_filter = name_filter;
    }

    pub fn set_loading(&mut self, loading: bool) {
        self.loading = loading;
        self.load_progress = None;
    }

    pub fn set_progress(&mut self, loaded: f64, total: f64) {
        self.load_progress = Some((loaded, total));
    }

    pub fn set_show_path(&mut self, show_path: bool) {
        self.show_path = show_path;
    }

    pub fn set_show_rename_hint(&mut self, show: bool) {
        self.show_rename_hint = show;
    }

    pub fn set_confirming_delete_path(&mut self, path: Option<JsString>) {
        self.confirming_delete_path = path;
    }

    pub fn set_status_message(&mut self, message: Option<StatusMessage>, auto_hide_ms: Option<u64>) {
        self.status_deadline = None;
        self.status_message = message;
        if self.status_message.is_some()
            && let Some(auto_hide_ms) = auto_hide_ms
        {
            self.status_deadline = Some(Instant::now() + Duration::from_millis(auto_hide_ms));
        }
    }

    pub fn status_message(&self) -> Option<&JsString> {
        self.status_message.as_ref().map(|status| &status.message)
    }

    /// Clear the transient status after its auto-hide delay.
    pub fn poll(&mut self, now: Instant) -> bool {
        if let Some(deadline) = self.status_deadline
            && now >= deadline
        {
            self.status_message = None;
            self.status_deadline = None;
            (self.request_render)();
            return true;
        }
        false
    }

    fn render_hints(&self, width: usize) -> (JsString, JsString) {
        if let Some(_path) = &self.confirming_delete_path {
            let confirm_hint = js_format!(
                "Delete session? {} · {}",
                key_hint("tui.select.confirm", "confirm"),
                key_hint("tui.select.cancel", "cancel")
            );
            (
                with_theme(|theme| theme.fg(ThemeColor::Error, truncate(&confirm_hint, width, "…"))),
                JsString::default(),
            )
        } else if let Some(status) = &self.status_message {
            let color = if status.kind == StatusKind::Error {
                ThemeColor::Error
            } else {
                ThemeColor::Accent
            };
            (
                with_theme(|theme| theme.fg(color, truncate(&status.message, width, "…"))),
                JsString::default(),
            )
        } else {
            self.render_key_hints(width)
        }
    }

    fn render_key_hints(&self, width: usize) -> (JsString, JsString) {
        let path_state = if self.show_path { "(on)" } else { "(off)" };
        let sep = with_theme(|theme| theme.fg(ThemeColor::Muted, " · "));
        let hint_1 = key_hint("tui.input.tab", "scope")
            + &sep
            + &with_theme(|theme| theme.fg(ThemeColor::Muted, "re:<pattern> regex · \"phrase\" exact"));
        let mut hint_2_parts = vec![
            key_hint("app.session.toggleSort", "sort"),
            key_hint("app.session.toggleNamedFilter", "named"),
            key_hint("app.session.delete", "delete"),
            key_hint("app.session.archive", "archive"),
            key_hint("app.session.togglePath", &js_format!("path {}", path_state)),
        ];
        if self.show_rename_hint {
            hint_2_parts.push(key_hint("app.session.rename", "rename"));
        }
        let hint_2 = hint_2_parts
            .into_iter()
            .reduce(|left, right| left + &sep + right)
            .unwrap_or_default();
        (truncate(&hint_1, width, "…"), truncate(&hint_2, width, "…"))
    }
}

impl SessionSelectorHeader {
    fn loading_text(&self) -> JsString {
        let progress_text = self.load_progress.map_or_else(
            || JsString::from("..."),
            |(loaded, total)| {
                js_format!(
                    "{}/{}",
                    pi_js_compat::number::js_number_to_string(loaded),
                    pi_js_compat::number::js_number_to_string(total)
                )
            },
        );
        with_theme(|theme| theme.fg(ThemeColor::Accent, &js_format!("Loading {}", progress_text)))
    }

    /// Every scope, with the active one marked: `◉ Current Folder | ○ All | ○ Archived`.
    fn scope_choices_text(&self) -> JsString {
        let muted = |text: &str| with_theme(|theme| theme.fg(ThemeColor::Muted, text));
        if self.loading {
            return muted("○ Current Folder | ") + &self.loading_text();
        }
        match self.scope {
            SessionScope::Current => self.active_scope_text() + &muted(" | ○ All | ○ Archived"),
            SessionScope::All => muted("○ Current Folder | ") + &self.active_scope_text() + &muted(" | ○ Archived"),
            SessionScope::Archived => muted("○ Current Folder | ○ All | ") + &self.active_scope_text(),
        }
    }

    /// Only the active scope (or the loading progress), for narrow terminals.
    fn active_scope_text(&self) -> JsString {
        if self.loading {
            return self.loading_text();
        }
        let label = match self.scope {
            SessionScope::Current => "◉ Current Folder",
            SessionScope::All => "◉ All",
            SessionScope::Archived => "◉ Archived",
        };
        with_theme(|theme| theme.fg(ThemeColor::Accent, label))
    }
}

impl SessionSelectorHeader {
    /// Scope, name filter and sort mode; collapses to the active scope when `width` is too narrow.
    fn filter_status_text(&self, width: usize) -> JsString {
        let sort_label = match self.sort_mode {
            SortMode::Threaded => "Threaded",
            SortMode::Recent => "Recent",
            SortMode::Relevance => "Fuzzy",
        };
        let sort_text = with_theme(|theme| theme.fg(ThemeColor::Muted, "Sort: "))
            + &with_theme(|theme| theme.fg(ThemeColor::Accent, sort_label));

        let name_label = if self.name_filter == NameFilter::All {
            "All"
        } else {
            "Named"
        };
        let name_text = with_theme(|theme| theme.fg(ThemeColor::Muted, "Name: "))
            + &with_theme(|theme| theme.fg(ThemeColor::Accent, name_label));

        let status_text = |scope_text: JsString| js_format!("{}  {}  {}", scope_text, name_text, sort_text);
        let right_text = status_text(self.scope_choices_text());
        if visible_width(&right_text) > width {
            // Keep the name filter and sort mode visible: show only the active scope.
            return status_text(self.active_scope_text());
        }
        right_text
    }
}

impl Component for SessionSelectorHeader {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let title = match self.scope {
            SessionScope::Current => "Resume Session (Current Folder)",
            SessionScope::All => "Resume Session (All)",
            SessionScope::Archived => "Resume Session (Archived)",
        };
        let left_text = with_theme(|theme| theme.bold(title));
        let right_text = truncate(&self.filter_status_text(width), width, "");
        let available_left = width.saturating_sub(visible_width(&right_text)).saturating_sub(1);
        let left = truncate(&left_text, available_left, "");
        let spacing = width
            .saturating_sub(visible_width(&left))
            .saturating_sub(visible_width(&right_text));

        let (hint_line_1, hint_line_2) = self.render_hints(width);

        vec![
            js_format!("{}{}{}", left, " ".repeat(spacing), right_text),
            hint_line_1,
            hint_line_2,
        ]
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {}

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
