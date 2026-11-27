//! Aligned question-center table and its keyboard interaction.

use std::rc::Rc;

use indexmap::IndexMap;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsString, JsValue};
use pi_js_compat::string::is_js_whitespace_unit;
use pi_tui::components::dynamic_border::DynamicBorder;
use pi_tui::components::text::Text;
use pi_tui::keys::is_key_repeat;
use pi_tui::tui::{Component, Focusable};
use pi_tui::utils::{truncate_to_width_with, visible_width};

use crate::core::keybindings::KeybindingsManager;
use crate::modes::interactive::components::keybinding_hints::{key_hint, raw_key_hint};
use crate::modes::interactive::theme::{ThemeColor, with_theme};
use crate::questions::question_center::{
    AgentQuestionEntry, AgentQuestionState, QuestionEntry, SessionAddress, session_name_key,
};

const MAX_VISIBLE_ROWS: usize = 10;
const GAP: &str = "  ";
const ROW_PREFIX_WIDTH: usize = 3;
const HEADERS: [&str; 8] = ["ref", "dir", "state", "age", "session", "question", "source", "answer"];
const SESSION_COLUMN: usize = 4;
const QUESTION_COLUMN: usize = 5;
const SOURCE_COLUMN: usize = 6;
const ANSWER_COLUMN: usize = 7;
const SHORT_ID_LENGTH: usize = 8;

#[derive(Clone)]
pub struct QuestionListOptions {
    pub heading: JsString,
    pub notice: JsString,
    pub empty_text: JsString,
    pub toggle_label: JsString,
    pub entries: Vec<QuestionEntry>,
    pub session_names: IndexMap<JsString, JsString>,
    pub now_ms: i64,
    pub closing_actions: Vec<JsString>,
    pub keybindings: KeybindingsManager,
    pub on_action: Rc<dyn Fn(JsString)>,
    pub on_entry: Rc<dyn Fn(QuestionEntry)>,
    pub on_cancel: Rc<dyn Fn()>,
    pub on_toggle_all: Rc<dyn Fn()>,
    pub on_refresh: Rc<dyn Fn()>,
    pub on_new_question: Rc<dyn Fn()>,
}

pub struct QuestionListComponent {
    options: QuestionListOptions,
    rows: Vec<Vec<JsString>>,
    border: DynamicBorder,
    selected_index: usize,
    scroll_top: usize,
    focused: bool,
}

impl QuestionListComponent {
    pub fn new(options: QuestionListOptions) -> Self {
        let rows = build_rows(&options);
        Self {
            options,
            rows,
            border: crate::modes::interactive::components::dynamic_border::dynamic_border(),
            selected_index: 0,
            scroll_top: 0,
            focused: false,
        }
    }

    pub fn update_session_names(&mut self, names: IndexMap<JsString, JsString>) {
        self.options.session_names = names;
        self.rows = build_rows(&self.options);
    }

    pub fn update(&mut self, entries: Vec<QuestionEntry>, names: IndexMap<JsString, JsString>, now_ms: i64) {
        let old_row = self.selected_index;
        let had_entries = !self.options.entries.is_empty();
        let selected_action = if had_entries && old_row >= self.options.entries.len() {
            self.options
                .closing_actions
                .get(old_row - self.options.entries.len())
                .cloned()
        } else {
            None
        };
        let selected_ref = self.options.entries.get(old_row).map(|entry| entry.ref_id().clone());
        self.options.entries = entries;
        self.options.session_names = names;
        self.options.now_ms = now_ms;
        self.rows = build_rows(&self.options);

        let selected_entry_index = selected_ref.as_ref().and_then(|reference| {
            self.options
                .entries
                .iter()
                .position(|entry| entry.ref_id() == reference)
        });
        let selected_action_index = selected_action.as_ref().and_then(|action| {
            self.options
                .closing_actions
                .iter()
                .position(|candidate| candidate == action)
        });
        self.selected_index = selected_entry_index
            .or_else(|| selected_action_index.map(|index| self.options.entries.len() + index))
            .unwrap_or(0);
        self.scroll_top = self.scroll_top.min(self.rows.len().saturating_sub(MAX_VISIBLE_ROWS));
        self.keep_selected_visible();
    }

    fn item_count(&self) -> usize {
        self.rows.len() + self.options.closing_actions.len()
    }

    fn move_selection(&mut self, delta: isize) {
        let item_count = self.item_count();
        if item_count == 0 {
            return;
        }
        self.selected_index = self.selected_index.saturating_add_signed(delta).min(item_count - 1);
        self.keep_selected_visible();
    }

    fn keep_selected_visible(&mut self) {
        if self.selected_index >= self.rows.len() {
            return;
        }
        if self.selected_index < self.scroll_top {
            self.scroll_top = self.selected_index;
        } else if self.selected_index >= self.scroll_top + MAX_VISIBLE_ROWS {
            self.scroll_top = self.selected_index - MAX_VISIBLE_ROWS + 1;
        }
    }

    fn confirm(&self) {
        if let Some(action_index) = self.selected_index.checked_sub(self.rows.len())
            && let Some(action) = self.options.closing_actions.get(action_index)
        {
            (self.options.on_action)(action.clone());
        } else if let Some(entry) = self.options.entries.get(self.selected_index) {
            (self.options.on_entry)(entry.clone());
        }
    }

    fn render_notice(&self, width: usize) -> Vec<JsString> {
        if self.options.notice.is_empty() {
            return Vec::new();
        }
        let color = if self.options.notice.starts_with("Error:") {
            ThemeColor::Error
        } else {
            ThemeColor::Success
        };
        Text::new(with_theme(|theme| theme.fg(color, &self.options.notice)), 1, 0).render(width)
    }

    fn render_table(&self, width: usize) -> Vec<JsString> {
        if self.rows.is_empty() {
            return vec![js_format!(
                "   {}",
                with_theme(|theme| theme.fg(ThemeColor::Muted, &self.options.empty_text))
            )];
        }
        let mut rows = vec![HEADERS.iter().map(|header| JsString::from(*header)).collect::<Vec<_>>()];
        rows.extend(self.rows.iter().cloned());
        let widths = column_widths(&rows, width);
        let mut lines = vec![table_line(
            &rows[0],
            &widths,
            &vec![ThemeColor::Dim; HEADERS.len()],
            "  ",
        )];
        let end = self.scroll_top.saturating_add(MAX_VISIBLE_ROWS).min(self.rows.len());
        for index in self.scroll_top..end {
            let marker = if index == self.selected_index { "→ " } else { "  " };
            lines.push(table_line(
                &self.rows[index],
                &widths,
                &row_colors(&self.options.entries[index], index == self.selected_index),
                marker,
            ));
        }
        if self.scroll_top > 0 || end < self.rows.len() {
            lines.push(with_theme(|theme| {
                theme.fg(
                    ThemeColor::Muted,
                    js_format!("   {}-{} of {}", self.scroll_top + 1, end, self.rows.len()),
                )
            }));
        }
        lines
    }

    fn action_line(&self, label: &JsString, index: usize, width: usize) -> JsString {
        let text = if index == self.selected_index {
            with_theme(|theme| theme.fg(ThemeColor::Accent, js_format!("→ {}", label)))
        } else {
            with_theme(|theme| theme.fg(ThemeColor::Text, js_format!("  {}", label)))
        };
        truncate_to_width_with(js_format!(" {}", text), width, "…", false)
    }

    fn hints(&self, width: usize) -> Vec<JsString> {
        let hints = [
            raw_key_hint("↑↓", "navigate"),
            key_hint("tui.select.confirm", "select"),
            key_hint("app.questions.new", "new question"),
            key_hint("app.questions.refresh", "refresh"),
            key_hint("app.questions.toggleAll", &self.options.toggle_label),
            key_hint("tui.select.cancel", "quit"),
        ];
        pack_hints(&hints, width)
    }
}

impl Component for QuestionListComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let heading = with_theme(|theme| theme.fg(ThemeColor::Accent, theme.bold(&self.options.heading)));
        let mut lines = self.border.render(width);
        lines.push(JsString::default());
        lines.extend(Text::new(heading, 1, 0).render(width));
        lines.extend(self.render_notice(width));
        lines.push(JsString::default());
        lines.extend(self.render_table(width));
        lines.push(JsString::default());
        for (index, action) in self.options.closing_actions.iter().enumerate() {
            lines.push(self.action_line(action, self.rows.len() + index, width));
        }
        lines.push(JsString::default());
        lines.extend(self.hints(width));
        lines.push(JsString::default());
        lines.extend(self.border.render(width));
        lines
            .into_iter()
            .map(|line| truncate_to_width_with(line, width, "…", false))
            .collect()
    }

    fn handle_input(&mut self, data: &JsString) {
        let keybindings = &self.options.keybindings;
        if keybindings.matches(data, "app.questions.refresh") {
            (self.options.on_refresh)();
        } else if keybindings.matches(data, "app.questions.new") {
            (self.options.on_new_question)();
        } else if keybindings.matches(data, "app.questions.toggleAll") {
            (self.options.on_toggle_all)();
        } else if keybindings.matches(data, "tui.select.up") || keybindings.matches(data, "app.questions.listUp") {
            self.move_selection(-1);
        } else if keybindings.matches(data, "tui.select.down") || keybindings.matches(data, "app.questions.listDown") {
            self.move_selection(1);
        } else if keybindings.matches(data, "tui.select.confirm") {
            self.confirm();
        } else if keybindings.matches(data, "tui.select.cancel") && !is_key_repeat(data) {
            (self.options.on_cancel)();
        }
    }

    fn invalidate(&mut self) {}

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}

impl Focusable for QuestionListComponent {
    fn focused(&self) -> bool {
        self.focused
    }

    fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }
}

fn build_rows(options: &QuestionListOptions) -> Vec<Vec<JsString>> {
    options
        .entries
        .iter()
        .map(|entry| question_cells(entry, &options.session_names, options.now_ms))
        .collect()
}

fn question_cells(entry: &QuestionEntry, names: &IndexMap<JsString, JsString>, now_ms: i64) -> Vec<JsString> {
    let (direction, question, answer) = match entry {
        QuestionEntry::Agent(agent) => {
            let answer = if agent.answers.is_some() {
                chosen_answers(agent)
            } else {
                JsString::default()
            };
            ("→ you", agent_questions_text(agent), answer)
        }
        QuestionEntry::User(user) => ("you →", user.question.clone(), user.answer.clone().unwrap_or_default()),
    };
    vec![
        entry.ref_id().clone(),
        direction.into(),
        question_state(entry).into(),
        format_age(entry.created_at(), now_ms),
        session_label(entry.session(), names),
        one_line(&question),
        answer_source(entry),
        one_line(&answer),
    ]
}

fn agent_questions_text(entry: &AgentQuestionEntry) -> JsString {
    let Some(questions) = entry.questions.as_ref().and_then(JsValue::as_array) else {
        return "undefined".into();
    };
    JsString::join(
        questions.iter().map(|question| {
            question
                .get("question")
                .map(js_json::to_js_string)
                .and_then(Result::ok)
                .unwrap_or_else(|| "undefined".into())
        }),
        " / ",
    )
}

fn chosen_answers(entry: &AgentQuestionEntry) -> JsString {
    let Some(questions) = entry.questions.as_ref().and_then(JsValue::as_array) else {
        return "?".into();
    };
    JsString::join(
        questions.iter().map(|question| {
            let question = question
                .get("question")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_else(|| "undefined".into());
            entry
                .answers
                .as_ref()
                .and_then(|answers| answers.get(&question))
                .filter(|answer| !matches!(answer, JsValue::Null))
                .map(js_json::to_js_string)
                .and_then(Result::ok)
                .unwrap_or_else(|| "?".into())
        }),
        " / ",
    )
}

fn answer_source(entry: &QuestionEntry) -> JsString {
    if question_state(entry) != "answered" {
        return JsString::default();
    }
    match entry {
        QuestionEntry::User(_) => "Agent".into(),
        QuestionEntry::Agent(entry) => match entry.answered_by.as_ref().and_then(JsValue::as_string) {
            Some(answered_by) if answered_by == "user" || answered_by == "local" => "you".into(),
            Some(answered_by) if answered_by == "supervisor" => "Supervisor".into(),
            _ => "unknown".into(),
        },
    }
}

fn question_state(entry: &QuestionEntry) -> &'static str {
    match entry {
        QuestionEntry::Agent(entry) => match entry.state {
            AgentQuestionState::Supervisor => "supervisor",
            AgentQuestionState::Open => "open",
            AgentQuestionState::Answered => "answered",
            AgentQuestionState::Cancelled => "cancelled",
        },
        QuestionEntry::User(entry) => match entry.state {
            crate::core::session_control_db::UserQuestionStatus::Open => "open",
            crate::core::session_control_db::UserQuestionStatus::Answered => "answered",
        },
    }
}

fn session_label(session: &SessionAddress, names: &IndexMap<JsString, JsString>) -> JsString {
    let local_host = pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str());
    let remote = session.host.as_ref().is_some_and(|host| host != &local_host);
    let name_key = if remote {
        session_name_key(session.host.as_ref(), &session.session_id)
    } else {
        session_name_key(None, &session.session_id)
    };
    if let Some(name) = names.get(&name_key).filter(|name| !name.is_empty()) {
        return name.clone();
    }
    let short_id = session.session_id.slice(0, SHORT_ID_LENGTH);
    if remote {
        js_format!("{}:{}", session.host.as_ref().cloned().unwrap_or_default(), short_id)
    } else {
        short_id
    }
}

pub fn format_age(iso: &str, now_ms: i64) -> JsString {
    let parsed = pi_js_compat::date::date_parse(iso);
    let minutes = ((now_ms as f64 - parsed) / 60_000.0).floor();
    if minutes.is_nan() {
        return "NaNd".into();
    }
    if minutes < 1.0 {
        return "now".into();
    }
    if minutes < 60.0 {
        return js_format!("{}m", minutes as i64);
    }
    let hours = (minutes / 60.0).floor();
    if hours < 24.0 {
        js_format!("{}h", hours as i64)
    } else {
        js_format!("{}d", (hours / 24.0).floor() as i64)
    }
}

fn one_line(text: &JsString) -> JsString {
    let mut result = JsString::default();
    let mut space = false;
    for unit in text.units() {
        if is_js_whitespace_unit(*unit) {
            if !space && !result.is_empty() {
                result.push_unit(u16::from(b' '));
            }
            space = true;
        } else {
            result.push_unit(*unit);
            space = false;
        }
    }
    result.trim()
}

fn column_widths(rows: &[Vec<JsString>], width: usize) -> Vec<usize> {
    let content = width.saturating_sub(ROW_PREFIX_WIDTH);
    let mut widths = (0..HEADERS.len())
        .map(|column| widest(rows, column))
        .collect::<Vec<_>>();
    widths[SESSION_COLUMN] = widths[SESSION_COLUMN]
        .min((content as f64 * 0.2).floor() as usize)
        .max(8);
    widths[SOURCE_COLUMN] = widths[SOURCE_COLUMN]
        .min((content as f64 * 0.12).floor() as usize)
        .max(10);
    widths[ANSWER_COLUMN] = widths[ANSWER_COLUMN]
        .min((content as f64 * 0.2).floor() as usize)
        .max(8);
    let others = widths
        .iter()
        .enumerate()
        .filter(|(column, _)| *column != QUESTION_COLUMN)
        .map(|(_, width)| *width)
        .sum::<usize>();
    widths[QUESTION_COLUMN] = content.saturating_sub(others + GAP.len() * (HEADERS.len() - 1)).max(1);
    widths
}

fn widest(rows: &[Vec<JsString>], column: usize) -> usize {
    rows.iter()
        .map(|row| row.get(column).map(visible_width).unwrap_or_default())
        .max()
        .unwrap_or_default()
}

fn row_colors(entry: &QuestionEntry, selected: bool) -> Vec<ThemeColor> {
    let main = if selected { ThemeColor::Accent } else { ThemeColor::Text };
    let state = match question_state(entry) {
        "open" => ThemeColor::Warning,
        "supervisor" => ThemeColor::Accent,
        "answered" => ThemeColor::Success,
        _ => ThemeColor::Muted,
    };
    vec![
        main,
        ThemeColor::Muted,
        state,
        ThemeColor::Muted,
        ThemeColor::Muted,
        main,
        ThemeColor::Muted,
        if selected {
            ThemeColor::Accent
        } else {
            ThemeColor::Success
        },
    ]
}

fn table_line(cells: &[JsString], widths: &[usize], colors: &[ThemeColor], marker: &str) -> JsString {
    let columns = cells.iter().enumerate().map(|(index, cell)| {
        let truncated = truncate_to_width_with(cell, widths[index], "…", true);
        with_theme(|theme| theme.fg(colors[index], truncated))
    });
    JsString::from(" ") + marker + &JsString::join(columns, GAP)
}

fn pack_hints(hints: &[JsString], width: usize) -> Vec<JsString> {
    let mut lines = Vec::new();
    let mut line = JsString::default();
    for hint in hints {
        let extended = if line.is_empty() {
            JsString::from(" ") + hint
        } else {
            line.clone() + GAP + hint
        };
        if !line.is_empty() && visible_width(&extended) > width {
            lines.push(line);
            line = JsString::from(" ") + hint;
        } else {
            line = extended;
        }
    }
    lines.push(line);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::session_control_db::UserQuestionStatus;
    use crate::questions::question_center::UserQuestionEntry;

    #[test]
    fn user_question_rows_keep_answer_source_session_name_and_compact_text() {
        let session_id = JsString::from("worker-0123456789");
        let host = pi_js_compat::node_fs::decode_node_path(gethostname::gethostname().as_os_str()) + "-remote";
        let names = IndexMap::from([(session_name_key(Some(&host), &session_id), "Build worker".into())]);
        let entry = QuestionEntry::User(UserQuestionEntry {
            ref_id: "u7".into(),
            id: 7,
            created_at: "2026-11-26T10:00:00.000Z".to_owned(),
            session: SessionAddress {
                session_id,
                host: Some(host),
            },
            question: "Why\r\nCI\tfailed?".into(),
            parent_id: Some(3),
            state: UserQuestionStatus::Answered,
            answer: Some("A missing lockfile.".into()),
            answered_at: Some("2026-11-26T10:04:00.000Z".to_owned()),
        });

        let cells = question_cells(
            &entry,
            &names,
            pi_js_compat::date::date_parse("2026-11-26T10:05:00.000Z") as i64,
        )
        .into_iter()
        .map(|cell| cell.to_utf8_lossy())
        .collect::<Vec<_>>();

        assert_eq!(
            cells,
            [
                "u7",
                "you →",
                "answered",
                "5m",
                "Build worker",
                "Why CI failed?",
                "Agent",
                "A missing lockfile."
            ]
        );
    }

    #[test]
    fn age_format_matches_javascript_for_boundaries_and_invalid_dates() {
        let now = pi_js_compat::date::date_parse("2026-11-26T10:00:00.000Z") as i64;
        assert_eq!(format_age("2026-11-26T09:59:30.000Z", now), "now");
        assert_eq!(format_age("2026-11-26T09:55:00.000Z", now), "5m");
        assert_eq!(format_age("2026-11-26T08:00:00.000Z", now), "2h");
        assert_eq!(format_age("2026-11-24T10:00:00.000Z", now), "2d");
        assert_eq!(format_age("not-a-date", now), "NaNd");
    }

    #[test]
    fn selection_uses_question_keys_and_survives_inserted_rows() {
        let selected = Rc::new(std::cell::RefCell::new(None));
        let selected_callback = Rc::clone(&selected);
        let keybindings = KeybindingsManager::new(Default::default(), None);
        let row = |reference: &str| {
            QuestionEntry::User(UserQuestionEntry {
                ref_id: reference.into(),
                id: reference[1..].parse().unwrap(),
                created_at: "2026-11-26T10:00:00.000Z".to_owned(),
                session: SessionAddress {
                    session_id: "worker".into(),
                    host: None,
                },
                question: format!("Question {reference}").into(),
                parent_id: None,
                state: UserQuestionStatus::Open,
                answer: None,
                answered_at: None,
            })
        };
        let mut list = QuestionListComponent::new(QuestionListOptions {
            heading: "Questions".into(),
            notice: JsString::default(),
            empty_text: "No questions.".into(),
            toggle_label: "all questions".into(),
            entries: vec![row("u1"), row("u2")],
            session_names: IndexMap::new(),
            now_ms: 0,
            closing_actions: vec!["Quit".into()],
            keybindings,
            on_action: Rc::new(|_| {}),
            on_entry: Rc::new(move |entry| *selected_callback.borrow_mut() = Some(entry.ref_id().clone())),
            on_cancel: Rc::new(|| {}),
            on_toggle_all: Rc::new(|| {}),
            on_refresh: Rc::new(|| {}),
            on_new_question: Rc::new(|| {}),
        });

        list.handle_input(&"j".into());
        list.update(vec![row("u0"), row("u1"), row("u2")], IndexMap::new(), 0);
        list.handle_input(&"\r".into());

        assert_eq!(*selected.borrow(), Some(JsString::from("u2")));
    }

    #[test]
    fn rendered_table_fits_the_terminal_width_and_shows_answered_user_rows() {
        crate::modes::interactive::theme::init_theme(None, false).unwrap();
        let entry = QuestionEntry::User(UserQuestionEntry {
            ref_id: "u7".into(),
            id: 7,
            created_at: "2026-11-26T10:00:00.000Z".to_owned(),
            session: SessionAddress {
                session_id: "worker-0123456789".into(),
                host: None,
            },
            question: "Why did CI fail?".into(),
            parent_id: None,
            state: UserQuestionStatus::Answered,
            answer: Some("A missing lockfile.".into()),
            answered_at: Some("2026-11-26T10:04:00.000Z".to_owned()),
        });
        let keybindings = KeybindingsManager::new(Default::default(), None);
        let mut list = QuestionListComponent::new(QuestionListOptions {
            heading: "All questions".into(),
            notice: JsString::default(),
            empty_text: "No questions.".into(),
            toggle_label: "unanswered only".into(),
            entries: vec![entry],
            session_names: IndexMap::new(),
            now_ms: pi_js_compat::date::date_parse("2026-11-26T10:05:00.000Z") as i64,
            closing_actions: vec!["Quit".into()],
            keybindings,
            on_action: Rc::new(|_| {}),
            on_entry: Rc::new(|_| {}),
            on_cancel: Rc::new(|| {}),
            on_toggle_all: Rc::new(|| {}),
            on_refresh: Rc::new(|| {}),
            on_new_question: Rc::new(|| {}),
        });

        let lines = list.render(140);
        assert!(lines.iter().all(|line| visible_width(line) <= 140));
        let output = JsString::join(lines, "\n");
        assert!(output.contains("All questions"));
        assert!(output.contains("u7"));
        assert!(output.contains("A missing lockfile."));
    }
}
