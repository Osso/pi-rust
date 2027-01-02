//! Tabbed question panel with UI-local state and no session or global IO.
use super::ask_questions::{PanelResult, Question, QuestionRace, panel_result_to_value};
use crate::core::extensions::types::{ExtensionUiComponent, ExtensionUiDone, ExtensionUiFactoryContext};
use crate::core::session_control_db::QuestionAnswerImage;
use crate::modes::interactive::theme::{Theme, ThemeBg, ThemeColor};
use pi_ai::types::ImageContent;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsObject as Map, JsString, JsValue as Value};
use pi_js_compat::string::is_js_whitespace_unit;
use pi_tui::components::input::{Input, InputOptions};
use pi_tui::tui::{Component, Focusable};
use pi_tui::utils::{truncate_to_width, visible_width, wrap_text_with_ansi};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

#[derive(Default)]
struct Answer {
    selected: Vec<JsString>,
    custom: Option<JsString>,
    images: Vec<ImageContent>,
}
impl Answer {
    fn has_answer(&self) -> bool {
        !self.selected.is_empty() || self.custom.is_some()
    }
    fn format(&self, question: &Question) -> JsString {
        if question.options.is_none() || question.multi_select != Some(true) {
            return self
                .custom
                .clone()
                .or_else(|| self.selected.first().cloned())
                .unwrap_or_default();
        }
        let mut selected = question
            .options
            .iter()
            .flatten()
            .filter(|option| self.selected.contains(&option.label))
            .map(|option| option.label.clone())
            .collect::<Vec<_>>();
        selected.extend(self.custom.clone());
        JsString::join(selected, ", ")
    }
}

enum InputAction {
    Submit(JsString),
    Escape,
}
struct State {
    answers: Vec<Answer>,
    cursors: Vec<usize>,
    inputs: Vec<Input>,
    tab: usize,
    editing: bool,
    finished: bool,
    draft_images: Vec<ImageContent>,
    paste_status: Option<JsString>,
}

/// Question text comes from the model: show control characters other than line feed as spaces
/// so it cannot drive the terminal. Answers keep the raw labels.
fn displayed_question_text(text: &JsString) -> JsString {
    pi_tui::utils::blank_control_characters_keeping_line_feeds(text)
}

fn format_single_line(text: &JsString) -> JsString {
    let units = text.units();
    let mut formatted = Vec::with_capacity(units.len());
    for run in units.chunk_by(|left, right| is_js_whitespace_unit(*left) && is_js_whitespace_unit(*right)) {
        if run.contains(&('\r' as u16)) || run.contains(&('\n' as u16)) {
            formatted.push(' ' as u16);
        } else {
            formatted.extend_from_slice(run);
        }
    }
    JsString::from_utf16(formatted)
}
fn option_marker(multi_select: bool, selected: bool) -> &'static str {
    match (multi_select, selected) {
        (true, true) => "[x] ",
        (true, false) => "[ ] ",
        (false, true) => "● ",
        (false, false) => "○ ",
    }
}

fn option_description(option: &super::ask_questions::QuestionOption, theme: &Theme) -> JsString {
    option
        .description
        .as_ref()
        .filter(|text| !text.is_empty())
        .map(|text| theme.fg(ThemeColor::Muted, &js_format!(" — {}", displayed_question_text(text))))
        .unwrap_or_default()
        + picture_note(option.image.as_ref(), theme)
}

fn picture_note(image: Option<&JsString>, theme: &Theme) -> JsString {
    image
        .map(|path| {
            theme.fg(
                ThemeColor::Muted,
                &js_format!(" [picture: {}]", displayed_question_text(path)),
            )
        })
        .unwrap_or_default()
}

fn question_tab_text(question: &Question, index: usize, answered: bool) -> JsString {
    let marker = if answered { "■" } else { "□" };
    let header = question.header.clone().unwrap_or_else(|| js_format!("Q{}", index + 1));
    let header = format_single_line(&displayed_question_text(&header));
    js_format!(" {} {} ", marker, header)
}

/// First tab label to show so that the labels from it onward, after an ellipsis, fit the width;
/// never past the active tab.
fn first_visible_tab(labels: &[JsString], active_tab: usize, width: usize) -> usize {
    let mut first = 0;
    while first < active_tab {
        let candidate = js_format!(" … {}", JsString::join(&labels[first..], " "));
        if visible_width(&candidate) <= width {
            break;
        }
        first += 1;
    }
    first
}

fn render_tab_label(theme: &Theme, text: &JsString, active: bool, inactive_color: ThemeColor) -> JsString {
    if active {
        theme.bg(ThemeBg::SelectedBg, theme.fg(ThemeColor::Text, text))
    } else {
        theme.fg(inactive_color, text)
    }
}

pub struct QuestionPanel {
    questions: Vec<Question>,
    context: ExtensionUiFactoryContext,
    done: ExtensionUiDone,
    race: Arc<QuestionRace>,
    focused: Cell<bool>,
    state: RefCell<State>,
    action: Rc<RefCell<Option<InputAction>>>,
    has_submit: bool,
}
impl QuestionPanel {
    pub fn new(questions: Vec<Question>, context: ExtensionUiFactoryContext, done: ExtensionUiDone) -> Self {
        Self::with_race(questions, context, done, Arc::new(QuestionRace::default()))
    }

    pub(super) fn with_race(
        questions: Vec<Question>,
        context: ExtensionUiFactoryContext,
        done: ExtensionUiDone,
        race: Arc<QuestionRace>,
    ) -> Self {
        let action = Rc::new(RefCell::new(None));
        let inputs = questions
            .iter()
            .map(|_| {
                let mut input = Input::new(InputOptions::default());
                let submit = action.clone();
                input.on_submit = Some(Rc::new(move |text| {
                    *submit.borrow_mut() = Some(InputAction::Submit(text.to_owned()))
                }));
                let escape = action.clone();
                input.on_escape = Some(Rc::new(move || *escape.borrow_mut() = Some(InputAction::Escape)));
                input
            })
            .collect();
        let state = State {
            answers: questions.iter().map(|_| Answer::default()).collect(),
            cursors: vec![0; questions.len()],
            inputs,
            tab: 0,
            editing: questions.first().is_some_and(|question| question.options.is_none()),
            finished: false,
            draft_images: Vec::new(),
            paste_status: None,
        };
        let has_submit = questions.len() > 1
            || questions
                .first()
                .is_some_and(|question| question.multi_select == Some(true));
        Self {
            questions,
            context,
            done,
            race,
            focused: Cell::new(false),
            state: RefCell::new(state),
            action,
            has_submit,
        }
    }
    fn tab_count(&self) -> usize {
        self.questions.len() + usize::from(self.has_submit)
    }
    fn is_submit(&self, state: &State) -> bool {
        self.has_submit && state.tab == self.questions.len()
    }
    fn is_free_text(&self, state: &State) -> bool {
        !self.is_submit(state) && self.questions[state.tab].options.is_none()
    }
    fn can_submit(&self, state: &State) -> bool {
        self.questions.iter().zip(&state.answers).all(|(question, answer)| {
            (question.options.is_some() && question.multi_select == Some(true)) || answer.has_answer()
        })
    }
    fn finish(&self, state: &mut State, cancelled: bool) {
        if state.finished {
            return;
        }
        state.finished = true;
        let mut answers = Map::new();
        for (question, answer) in self.questions.iter().zip(&state.answers) {
            // Match object assignment semantics: the inherited `__proto__` setter
            // ignores string values instead of creating an own answer property.
            if question.question != "__proto__" && (!cancelled || answer.has_answer()) {
                answers.insert(question.question.clone(), Value::String(answer.format(question)));
            }
        }
        let result = PanelResult {
            answers: Value::Object(answers),
            cancelled,
            answered_by: None,
            images: self.answer_images(state),
        };
        if self.race.settle(&result) {
            self.done.call(Some(panel_result_to_value(&result)));
        }
    }
    fn answer_images(&self, state: &State) -> Vec<QuestionAnswerImage> {
        self.questions
            .iter()
            .zip(&state.answers)
            .filter(|(question, _)| question.question != "__proto__")
            .flat_map(|(question, answer)| {
                answer.images.iter().enumerate().filter_map(move |(index, image)| {
                    let marker = format!("[image {}]", index + 1);
                    let text = answer.custom.as_ref()?;
                    text.contains(marker.as_str()).then(|| QuestionAnswerImage {
                        question: question.question.clone(),
                        mime_type: image.mime_type.clone(),
                        data: image.data.to_string(),
                    })
                })
            })
            .collect()
    }
    fn move_to_tab(&self, state: &mut State, next: usize) {
        state.paste_status = None;
        state.tab = next.min(self.tab_count() - 1);
        state.editing = self.is_free_text(state);
    }
    fn advance(&self, state: &mut State) {
        if !self.has_submit {
            self.finish(state, false);
        } else {
            self.move_to_tab(state, state.tab + 1);
        }
    }
    fn activate_row(&self, state: &mut State) {
        let tab = state.tab;
        let option = self.questions[tab]
            .options
            .as_ref()
            .and_then(|options| options.get(state.cursors[tab]));
        let Some(option) = option else {
            state.editing = true;
            state.draft_images = state.answers[tab].images.clone();
            state.inputs[tab].set_value(state.answers[tab].custom.clone().unwrap_or_default());
            return;
        };
        if self.questions[tab].multi_select == Some(true) {
            let selected = &mut state.answers[tab].selected;
            if let Some(index) = selected.iter().position(|label| label == &option.label) {
                selected.remove(index);
            } else {
                selected.push(option.label.clone());
            }
        } else {
            state.answers[tab] = Answer {
                selected: vec![option.label.clone()],
                custom: None,
                images: Vec::new(),
            };
            self.advance(state);
        }
    }
    fn edit_answer(&self, state: &mut State, data: &JsString) {
        let free = self.is_free_text(state);
        let kb = &self.context.keybindings;
        state.paste_status = None;
        if kb.matches(data, "app.clipboard.pasteImage") {
            self.paste_image(state, free);
            return;
        }
        if free && kb.matches(data, "app.questions.next") && !kb.matches(data, "tui.editor.cursorRight") {
            self.move_to_tab(state, state.tab + 1);
            return;
        }
        if free && kb.matches(data, "app.questions.previous") && !kb.matches(data, "tui.editor.cursorLeft") {
            self.move_to_tab(state, state.tab.saturating_sub(1));
            return;
        }
        let tab = state.tab;
        state.inputs[tab].handle_input(data);
        let action = self.action.borrow_mut().take();
        match action {
            Some(InputAction::Submit(value)) => self.save_text_answer(state, value, free),
            Some(InputAction::Escape) => self.cancel_text_edit(state, free),
            None => {}
        }
        if free {
            let text = state.inputs[tab].get_value().trim();
            state.answers[tab].custom = (!text.is_empty()).then(|| text.to_owned());
        }
    }
    fn cancel_text_edit(&self, state: &mut State, free: bool) {
        if free {
            self.finish(state, true);
        } else {
            state.draft_images.clear();
            state.editing = false;
        }
        self.context.tui.request_render();
    }
    fn save_text_answer(&self, state: &mut State, value: JsString, free: bool) {
        let tab = state.tab;
        let text = value.trim();
        state.answers[tab].custom = (!text.is_empty()).then_some(text.clone());
        if !free {
            state.answers[tab].images = std::mem::take(&mut state.draft_images);
        }
        if free && text.is_empty() {
            return;
        }
        state.editing = false;
        if self.questions[tab].multi_select != Some(true) && !text.is_empty() {
            state.answers[tab].selected.clear();
            self.advance(state);
        }
        self.context.tui.request_render();
    }
    fn paste_image(&self, state: &mut State, free: bool) {
        let tab = state.tab;
        let images = if free {
            &mut state.answers[tab].images
        } else {
            &mut state.draft_images
        };
        const MAX_IMAGES: usize = 4;
        if images.len() >= MAX_IMAGES {
            state.paste_status = Some("Maximum 4 images per answer".into());
            return;
        }
        let image = match self.context.tui.read_clipboard_image() {
            Ok(image) => image,
            Err(message) => {
                state.paste_status = Some(message);
                return;
            }
        };
        images.push(image);
        let input = &mut state.inputs[tab];
        let current = input.get_value().clone();
        let separator = if current.is_empty() { "" } else { " " };
        input.set_value(js_format!("{}{}[image {}]", current, separator, images.len()));
        if free {
            state.answers[tab].custom = Some(input.get_value().clone());
        }
    }
    fn handle_key(&self, state: &mut State, data: &JsString) {
        if state.editing {
            self.edit_answer(state, data);
            return;
        }
        let kb = &self.context.keybindings;
        if kb.matches(data, "app.questions.next") {
            self.move_to_tab(state, state.tab + 1);
        } else if kb.matches(data, "app.questions.previous") {
            self.move_to_tab(state, state.tab.saturating_sub(1));
        } else if kb.matches(data, "tui.select.cancel") {
            self.finish(state, true);
        } else if self.is_submit(state) {
            if kb.matches(data, "tui.select.confirm") && self.can_submit(state) {
                self.finish(state, false);
            }
        } else if kb.matches(data, "tui.select.up") {
            state.cursors[state.tab] = state.cursors[state.tab].saturating_sub(1);
        } else if kb.matches(data, "tui.select.down") {
            state.cursors[state.tab] =
                (state.cursors[state.tab] + 1).min(self.questions[state.tab].options.as_ref().map_or(0, Vec::len));
        } else if kb.matches(data, "tui.select.confirm") {
            self.activate_row(state);
        }
    }
    fn render_tab_bar(&self, state: &State, width: usize, theme: &Theme) -> JsString {
        let mut labels = self
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| {
                let text = question_tab_text(question, index, state.answers[index].has_answer());
                render_tab_label(theme, &text, index == state.tab, ThemeColor::Muted)
            })
            .collect::<Vec<_>>();
        let submit_color = if self.can_submit(state) {
            ThemeColor::Success
        } else {
            ThemeColor::Dim
        };
        labels.push(render_tab_label(
            theme,
            &" ✓ Submit ".into(),
            self.is_submit(state),
            submit_color,
        ));
        let first = first_visible_tab(&labels, state.tab, width);
        let prefix = if first > 0 { "… " } else { "" };
        truncate_to_width(
            &js_format!(" {}{}", prefix, JsString::join(&labels[first..], " ")),
            width,
        )
    }
    fn render_options(&self, state: &State, width: usize, theme: &Theme) -> Vec<JsString> {
        let question = &self.questions[state.tab];
        let Some(options) = &question.options else {
            return Vec::new();
        };
        let answer = &state.answers[state.tab];
        let mut rows = options
            .iter()
            .map(|option| {
                let selected = answer.selected.contains(&option.label);
                let marker = option_marker(question.multi_select == Some(true), selected);
                let description = option_description(option, theme);
                (marker, displayed_question_text(&option.label), description)
            })
            .enumerate()
            .map(|(index, (marker, label, description))| {
                js_format!("{}{}. {}{}", marker, index + 1, label, description)
            })
            .collect::<Vec<_>>();
        rows.push(
            answer
                .custom
                .as_ref()
                .map_or_else(|| "  Other".into(), |text| js_format!("✎ Other: {}", text)),
        );
        render_option_rows(rows, state.cursors[state.tab], width, theme)
    }

    fn render_body(&self, state: &mut State, width: usize, theme: &Theme) -> Vec<JsString> {
        if self.is_submit(state) {
            return self.render_submit_summary(state, width, theme);
        }
        let mut lines = wrap_text_with_ansi(
            theme.fg(
                ThemeColor::Text,
                displayed_question_text(&self.questions[state.tab].question),
            ) + picture_note(self.questions[state.tab].image.as_ref(), theme),
            width.saturating_sub(2).max(1),
        )
        .into_iter()
        .map(|line| js_format!(" {}", line))
        .collect::<Vec<_>>();
        lines.push(JsString::default());
        lines.extend(self.render_options(state, width, theme));
        if state.editing {
            let input = &mut state.inputs[state.tab];
            input.set_focused(self.focused.get());
            lines.extend([
                JsString::default(),
                truncate_to_width(&js_format!(" {}", theme.fg(ThemeColor::Muted, "Your answer:")), width),
            ]);
            lines.extend(input.render(width.saturating_sub(2).max(1)));
            if let Some(status) = &state.paste_status {
                lines.push(truncate_to_width(theme.fg(ThemeColor::Warning, status), width));
            }
        }
        lines
    }
    fn render_submit_summary(&self, state: &State, width: usize, theme: &Theme) -> Vec<JsString> {
        let mut lines = self
            .questions
            .iter()
            .zip(&state.answers)
            .map(|(question, answer)| {
                let value = if answer.has_answer() {
                    displayed_question_text(&answer.format(question))
                } else {
                    theme.fg(ThemeColor::Warning, "—")
                };
                let question_text = format_single_line(&displayed_question_text(&question.question));
                truncate_to_width(
                    &js_format!(
                        "   {}→ {}",
                        theme.fg(ThemeColor::Muted, &js_format!("{} ", question_text)),
                        value
                    ),
                    width,
                )
            })
            .collect::<Vec<_>>();
        let status = if self.can_submit(state) {
            theme.fg(ThemeColor::Success, "Enter to submit")
        } else {
            theme.fg(ThemeColor::Warning, "Answer every question to submit")
        };
        lines.extend([
            JsString::default(),
            truncate_to_width(&js_format!("   {}", status), width),
        ]);
        lines
    }
    fn help(&self, state: &State) -> JsString {
        if self.is_free_text(state) {
            return js_format!(
                "{}Enter save • Esc cancel",
                if self.tab_count() > 1 {
                    "Tab/Shift+Tab questions • "
                } else {
                    ""
                }
            );
        }
        if state.editing {
            return "Enter save • Esc back".into();
        }
        js_format!(
            "{}↑↓ move • Enter {} • Esc cancel",
            if self.tab_count() > 1 {
                "←→ questions • "
            } else {
                ""
            },
            if self
                .questions
                .get(state.tab)
                .is_some_and(|question| question.multi_select == Some(true))
            {
                "toggle"
            } else {
                "select"
            }
        )
    }
}
impl ExtensionUiComponent for QuestionPanel {
    fn focused(&self) -> Option<bool> {
        Some(self.focused.get())
    }
    fn set_focused(&self, value: bool) {
        self.focused.set(value);
    }
    fn handle_input(&self, data: &JsString) {
        self.handle_key(&mut self.state.borrow_mut(), data);
        self.context.tui.request_render();
    }
    fn render(&self, width: usize) -> Vec<JsString> {
        let theme = self.context.theme.read();
        let mut state = self.state.borrow_mut();
        let rule = theme.fg(ThemeColor::Accent, "─".repeat(width.max(1)));
        let mut lines = vec![rule.clone()];
        if self.tab_count() > 1 {
            lines.extend([self.render_tab_bar(&state, width, &theme), JsString::default()]);
        }
        lines.extend(self.render_body(&mut state, width, &theme));
        let help = truncate_to_width(&js_format!(" {}", theme.fg(ThemeColor::Dim, self.help(&state))), width);
        lines.extend([JsString::default(), help, rule]);
        lines
    }
}

#[cfg(test)]
mod raw_answer_tests {
    use super::super::ask_questions::QuestionOption;
    use super::*;

    #[test]
    fn custom_and_multi_select_answers_keep_original_units() {
        let raw = JsString::from_utf16(vec![0xd800]);
        let label = JsString::from("choice-") + &raw;
        let custom = JsString::from("other-") + &raw;
        let question = Question {
            question: "question".into(),
            header: None,
            options: Some(vec![QuestionOption {
                label: label.clone(),
                description: None,
                preview: None,
                image: None,
            }]),
            multi_select: Some(true),
            image: None,
        };
        let answer = Answer {
            selected: vec![label.clone()],
            custom: Some(custom.clone()),
            images: Vec::new(),
        };
        assert_eq!(answer.format(&question), label + ", " + custom);
    }
}

#[cfg(test)]
mod supervisor_race_tests {
    use super::*;
    use pi_js_compat::js_json as json;

    #[test]
    fn first_local_answer_rejects_a_later_supervisor_answer() {
        let race = QuestionRace::default();
        assert!(race.settle(&PanelResult {
            answers: json!({"Question?":"local"}),
            cancelled: false,
            answered_by: None,
            images: Vec::new(),
        }));
        assert!(!race.settle(&PanelResult {
            answers: json!({"Question?":"remote"}),
            cancelled: false,
            answered_by: Some("supervisor".into()),
            images: Vec::new(),
        }));
        assert_eq!(race.current().unwrap().answers["Question?"], json!("local"));
    }
}

fn render_option_rows(rows: Vec<JsString>, cursor: usize, width: usize, theme: &Theme) -> Vec<JsString> {
    rows.into_iter()
        .enumerate()
        .map(|(index, text)| {
            let active = index == cursor;
            let prefix = if active {
                theme.fg(ThemeColor::Accent, "> ")
            } else {
                "  ".into()
            };
            let text = format_single_line(&text);
            let text = if active {
                theme.fg(ThemeColor::Accent, &text)
            } else {
                text
            };
            truncate_to_width(&js_format!(" {}{}", prefix, text), width)
        })
        .collect()
}
