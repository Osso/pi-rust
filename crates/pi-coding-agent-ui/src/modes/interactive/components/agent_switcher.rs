//! Ported from `packages/coding-agent/src/modes/interactive/components/agent-switcher.ts`.

use crate::core::multi_agent_store::lifecycle_name;
use std::rc::Rc;

use pi_js_compat::{js_format, js_json::JsString};
use pi_tui::components::spacer::Spacer;
use pi_tui::components::text::Text;
use pi_tui::keybindings::get_keybindings;
use pi_tui::tui::{Component, ComponentRef, Container, component};
use pi_tui::utils::{truncate_to_width_with, visible_width};

use super::super::theme::{ThemeBg, ThemeColor, with_theme};
use super::keybinding_hints::{key_hint, raw_key_hint};
use crate::core::multi_agent_store::{AgentLifecycle, AgentSnapshot, is_active_lifecycle};

const MAIN_THREAD_AGENT_ID: &str = "main";
const MAX_VISIBLE_AGENTS: usize = 10;

struct AgentSwitcherRow {
    agent: AgentSnapshot,
    tree_prefix: JsString,
}

fn format_lifecycle(lifecycle: AgentLifecycle) -> JsString {
    JsString::from(lifecycle_name(lifecycle)).replace("_", " ")
}

fn format_agent_id(agent_id: &JsString) -> JsString {
    if agent_id.len() <= 12 {
        return agent_id.to_owned();
    }
    agent_id.slice(0, 11) + "…"
}

fn append_agent(
    rows: &mut Vec<AgentSwitcherRow>,
    children_by_parent_id: &std::collections::HashMap<JsString, Vec<AgentSnapshot>>,
    agent: &AgentSnapshot,
    prefix: &JsString,
    is_last_sibling: bool,
    is_root: bool,
) {
    let tree_prefix = if is_root {
        JsString::default()
    } else {
        js_format!("{}{}", prefix, if is_last_sibling { "└─ " } else { "├─ " })
    };
    rows.push(AgentSwitcherRow {
        agent: agent.clone(),
        tree_prefix,
    });
    let children = children_by_parent_id
        .get(&agent.id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let child_prefix = if is_root {
        JsString::default()
    } else {
        js_format!("{}{}", prefix, if is_last_sibling { "   " } else { "│  " })
    };
    for (child_index, child) in children.iter().enumerate() {
        append_agent(
            rows,
            children_by_parent_id,
            child,
            &child_prefix,
            child_index == children.len() - 1,
            false,
        );
    }
}

fn build_agent_rows(agents: &[AgentSnapshot]) -> Vec<AgentSwitcherRow> {
    let visible_agent_ids: std::collections::HashSet<&JsString> = agents.iter().map(|agent| &agent.id).collect();
    let mut children_by_parent_id: std::collections::HashMap<JsString, Vec<AgentSnapshot>> =
        std::collections::HashMap::new();
    let mut roots: Vec<AgentSnapshot> = Vec::new();

    let parent_is_visible = |parent_id: &&JsString| visible_agent_ids.contains(parent_id);
    for agent in agents {
        let parent = agent.parent_id.as_ref().filter(parent_is_visible);
        match parent {
            Some(parent_id) => children_by_parent_id
                .entry(parent_id.to_owned())
                .or_default()
                .push(agent.clone()),
            None => roots.push(agent.clone()),
        }
    }

    let mut rows = Vec::new();
    for (root_index, root) in roots.iter().enumerate() {
        append_agent(
            &mut rows,
            &children_by_parent_id,
            root,
            &JsString::default(),
            root_index == roots.len() - 1,
            true,
        );
    }
    rows
}

/// Returns the current agents; the switcher reads it on every render so it stays live.
pub type AgentListSource = Rc<dyn Fn() -> Vec<AgentSnapshot>>;

struct AgentSwitcherList {
    all_agents: Vec<AgentSnapshot>,
    agents_source: AgentListSource,
    on_cancel: Rc<dyn Fn()>,
    on_inactive_select: Rc<dyn Fn(AgentSnapshot)>,
    on_select: Rc<dyn Fn(JsString)>,
    selected_agent_id: Option<JsString>,
    selected_index: usize,
    show_closed_agents: bool,
}

impl AgentSwitcherList {
    fn new(
        agents_source: AgentListSource,
        selected_agent_id: Option<JsString>,
        on_select: Rc<dyn Fn(JsString)>,
        on_cancel: Rc<dyn Fn()>,
        on_inactive_select: Rc<dyn Fn(AgentSnapshot)>,
    ) -> Self {
        let agents = agents_source();
        let active_agents: Vec<AgentSnapshot> = agents
            .iter()
            .filter(|agent| is_active_lifecycle(agent.lifecycle))
            .cloned()
            .collect();
        let selected_agent_index = build_agent_rows(&active_agents)
            .iter()
            .position(|row| Some(&row.agent.id) == selected_agent_id.as_ref())
            .map_or(0, |index| index + 1);
        Self {
            all_agents: agents,
            agents_source,
            on_cancel,
            on_inactive_select,
            on_select,
            selected_agent_id,
            selected_index: selected_agent_index,
            show_closed_agents: false,
        }
    }

    fn agents(&self) -> Vec<AgentSnapshot> {
        if self.show_closed_agents {
            self.all_agents.clone()
        } else {
            self.all_agents
                .iter()
                .filter(|agent| is_active_lifecycle(agent.lifecycle))
                .cloned()
                .collect()
        }
    }

    fn agent_rows(&self) -> Vec<AgentSwitcherRow> {
        build_agent_rows(&self.agents())
    }

    fn render_main_thread_line(&self, width: usize, index: usize) -> JsString {
        let is_selected = index == self.selected_index;
        let cursor = selection_cursor(is_selected);
        let left_text = js_format!("{}{}", cursor, with_theme(|theme| theme.bold("Main thread")));
        let child_selected = self
            .all_agents
            .iter()
            .any(|agent| Some(&agent.id) == self.selected_agent_id.as_ref() && is_active_lifecycle(agent.lifecycle));
        let right_text = if child_selected {
            JsString::default()
        } else {
            with_theme(|theme| theme.fg(ThemeColor::Muted, "current"))
        };
        compose_row_line(&[left_text], &right_text, width, is_selected)
    }

    fn render_agent_line(&self, row: &AgentSwitcherRow, index: usize, width: usize) -> JsString {
        let agent = &row.agent;
        let is_selected = index == self.selected_index;
        let is_current = Some(&agent.id) == self.selected_agent_id.as_ref() && is_active_lifecycle(agent.lifecycle);
        let label = js_format!("{}{}", selection_cursor(is_selected), agent_row_label(row, index));
        let id_text = with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!(" {}", format_agent_id(&agent.id))));
        let right_text = agent_status_text(agent, is_current);
        // A long name is cut with `…` so the ID and lifecycle stay visible (user decision 2026-12-11).
        let fixed_width = visible_width(&label) + visible_width(&id_text) + visible_width(&right_text) + 1;
        let name = truncate_to_width_with(&agent.display_name, width.saturating_sub(fixed_width), "…", false);
        let name = with_theme(|theme| theme.bold(&name));
        compose_row_line(&[label, name, id_text], &right_text, width, is_selected)
    }

    fn toggle_closed_agents(&mut self) {
        self.keep_highlight_across(|list| list.show_closed_agents = !list.show_closed_agents);
    }

    /// Reloads the agents so lifecycle changes show while the switcher is open (QA r87: a
    /// finished child stayed `running` here while the status widget showed it done).
    fn refresh_agents(&mut self) {
        let agents = (self.agents_source)();
        self.keep_highlight_across(|list| list.all_agents = agents);
    }

    /// Applies `change` to the visible rows and keeps the highlighted agent highlighted when it is
    /// still listed; otherwise clamps the highlight to the new row count.
    fn keep_highlight_across(&mut self, change: impl FnOnce(&mut Self)) {
        let current_rows = self.agent_rows();
        let highlighted_id = self
            .selected_index
            .checked_sub(1)
            .and_then(|index| current_rows.get(index))
            .map(|row| row.agent.id.clone());
        change(self);

        let updated_rows = self.agent_rows();
        let highlighted_row = highlighted_id
            .as_ref()
            .and_then(|id| updated_rows.iter().position(|row| &row.agent.id == id));
        self.selected_index =
            highlighted_row.map_or_else(|| self.selected_index.min(updated_rows.len()), |index| index + 1);
    }

    fn confirm_selection(&self) {
        if self.selected_index == 0 {
            (self.on_select)(MAIN_THREAD_AGENT_ID.into());
            return;
        }
        let rows = self.agent_rows();
        let Some(row) = rows.get(self.selected_index - 1) else {
            return;
        };
        if !is_active_lifecycle(row.agent.lifecycle) {
            (self.on_inactive_select)(row.agent.clone());
            return;
        }
        (self.on_select)(row.agent.id.clone());
    }
}

impl Component for AgentSwitcherList {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.refresh_agents();
        let mut lines = self.render_visible_rows(width);
        let row_count = self.agent_rows().len() + 1;
        if row_count > MAX_VISIBLE_AGENTS {
            let scroll_text = js_format!("  ({}/{})", self.selected_index + 1, row_count);
            lines.push(with_theme(|theme| {
                theme.fg(
                    ThemeColor::Muted,
                    truncate_to_width_with(&scroll_text, width, "", false),
                )
            }));
        }
        let hidden_count = self
            .all_agents
            .iter()
            .filter(|agent| !is_active_lifecycle(agent.lifecycle))
            .count();
        if hidden_count > 0 {
            let plural = if hidden_count == 1 { "" } else { "s" };
            let status = if self.show_closed_agents {
                js_format!("  Showing {} closed agent{}", hidden_count, plural)
            } else {
                js_format!("  {} closed agent{} hidden", hidden_count, plural)
            };
            lines.push(with_theme(|theme| {
                theme.fg(ThemeColor::Dim, truncate_to_width_with(&status, width, "", false))
            }));
        }
        lines
    }

    fn handle_input(&mut self, key_data: &JsString) {
        let keybindings = get_keybindings();
        if keybindings.matches(key_data, "tui.select.up") {
            self.selected_index = self.selected_index.saturating_sub(1);
            return;
        }
        if keybindings.matches(key_data, "tui.select.down") {
            self.selected_index = (self.selected_index + 1).min(self.agent_rows().len());
            return;
        }
        if keybindings.matches(key_data, "tui.select.pageUp") {
            self.selected_index = self.selected_index.saturating_sub(MAX_VISIBLE_AGENTS);
            return;
        }
        if keybindings.matches(key_data, "tui.select.pageDown") {
            self.selected_index = (self.selected_index + MAX_VISIBLE_AGENTS).min(self.agent_rows().len());
            return;
        }
        if keybindings.matches(key_data, "app.agent.toggleClosed") {
            self.toggle_closed_agents();
            return;
        }
        if keybindings.matches(key_data, "tui.select.confirm") {
            self.confirm_selection();
            return;
        }
        if keybindings.matches(key_data, "tui.select.cancel") {
            (self.on_cancel)();
        }
    }

    fn invalidate(&mut self) {}
}

impl AgentSwitcherList {
    fn render_visible_rows(&self, width: usize) -> Vec<JsString> {
        let rows = self.agent_rows();
        let row_count = rows.len() + 1;
        let start_index = self
            .selected_index
            .saturating_sub(MAX_VISIBLE_AGENTS / 2)
            .min(row_count.saturating_sub(MAX_VISIBLE_AGENTS));
        let end_index = (start_index + MAX_VISIBLE_AGENTS).min(row_count);
        let mut lines = Vec::new();
        for index in start_index..end_index {
            if index == 0 {
                lines.push(self.render_main_thread_line(width, index));
                continue;
            }
            if let Some(row) = rows.get(index - 1) {
                lines.push(self.render_agent_line(row, index, width));
            }
        }
        lines
    }
}

/// Agent tree switcher with borders and key hints.
pub struct AgentSwitcherComponent {
    container: Container,
    list: ComponentRef,
}

impl AgentSwitcherComponent {
    pub fn new(
        agents_source: AgentListSource,
        selected_agent_id: Option<JsString>,
        on_select: Rc<dyn Fn(JsString)>,
        on_cancel: Rc<dyn Fn()>,
        on_inactive_select: Rc<dyn Fn(AgentSnapshot)>,
    ) -> Self {
        let list = AgentSwitcherList::new(
            agents_source,
            selected_agent_id,
            on_select,
            on_cancel,
            on_inactive_select,
        );
        let list = component(list);

        let mut container = Container::new();
        container.add_child(component(dynamic_border_with_accent()));
        container.add_child(component(Spacer::new(1)));
        container.add_child(component(Text::new(
            with_theme(|theme| theme.fg(ThemeColor::Accent, theme.bold("  Agents"))),
            1,
            0,
        )));
        container.add_child(component(Text::new(switcher_key_hints(), 1, 0)));
        container.add_child(component(Spacer::new(1)));
        container.add_child(Rc::clone(&list));
        container.add_child(component(Spacer::new(1)));
        container.add_child(component(dynamic_border_with_accent()));

        Self { container, list }
    }
}

fn switcher_key_hints() -> JsString {
    raw_key_hint("↑↓", "navigate")
        + "  "
        + &key_hint("tui.select.confirm", "select")
        + "  "
        + &key_hint("app.agent.toggleClosed", "closed")
        + "  "
        + &key_hint("tui.select.cancel", "cancel")
}

/// Tree prefix, slot and row number of an agent row, before its display name.
fn agent_row_label(row: &AgentSwitcherRow, index: usize) -> JsString {
    let slot_label = row
        .agent
        .slot
        .as_ref()
        .map_or_else(|| JsString::from("--"), |slot| js_format!("#{}", slot.index));
    let row_label = js_format!("{}.", index + 1);
    with_theme(|theme| {
        theme.fg(
            ThemeColor::Muted,
            &js_format!("{}{} {} ", &row.tree_prefix, slot_label, row_label),
        )
    })
}

/// Lifecycle, agent type and selection markers shown at the right edge of an agent row.
fn agent_status_text(agent: &AgentSnapshot, is_current: bool) -> JsString {
    let selected_marker = if is_current { " selected" } else { "" };
    let inactive_marker = if is_active_lifecycle(agent.lifecycle) {
        ""
    } else {
        " inactive"
    };
    let lifecycle = format_lifecycle(agent.lifecycle);
    with_theme(|theme| {
        theme.fg(
            ThemeColor::Muted,
            &js_format!(
                "{}{} {}{}",
                lifecycle,
                inactive_marker,
                &agent.agent_type,
                selected_marker
            ),
        )
    })
}

fn selection_cursor(is_selected: bool) -> JsString {
    if is_selected {
        with_theme(|theme| theme.fg(ThemeColor::Accent, "› "))
    } else {
        JsString::from("  ")
    }
}

/// Pads `left_text` and `right_text` apart to `width`, highlights selected rows, and truncates.
/// Left parts, padding and right text in one row. Each left part is measured on its own, so a
/// grapheme cannot span two parts (for example a display name ending in a prepended mark).
fn compose_row_line(left_parts: &[JsString], right_text: &JsString, width: usize, is_selected: bool) -> JsString {
    let left_width: usize = left_parts.iter().map(visible_width).sum();
    let spacing = width.saturating_sub(left_width + visible_width(right_text)).max(1);
    let mut line =
        left_parts.iter().fold(JsString::default(), |line, part| line + part) + &" ".repeat(spacing) + right_text;
    if is_selected {
        line = with_theme(|theme| theme.bg(ThemeBg::SelectedBg, &line));
    }
    truncate_to_width_with(&line, width, "", false)
}

fn dynamic_border_with_accent() -> pi_tui::components::dynamic_border::DynamicBorder {
    pi_tui::components::dynamic_border::DynamicBorder::new(Rc::new(|line: &JsString| {
        with_theme(|theme| theme.fg(ThemeColor::Accent, line))
    }))
}

impl Component for AgentSwitcherComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.container.render(width)
    }

    fn handle_input(&mut self, key_data: &JsString) {
        self.list.borrow_mut().handle_input(key_data);
    }

    fn invalidate(&mut self) {
        self.container.invalidate();
    }
}
