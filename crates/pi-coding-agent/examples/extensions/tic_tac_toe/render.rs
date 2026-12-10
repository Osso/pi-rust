use super::{Board, Details, MOVE_TYPE, OVER_TYPE, State, result_details, text_component, win_line};
use pi_agent_core::AgentToolResult;
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::modes::interactive::theme::{Theme, ThemeColor as C};
use pi_js_compat::{js_format, js_json::JsString};
use pi_tui::{
    tui::{Component, ComponentRef, component},
    utils::{truncate_to_width, visible_width},
};
use std::sync::Arc;

pub(super) fn register_game_renderers(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.register_message_renderer(
        MOVE_TYPE,
        Arc::new(|message, options, theme| {
            let d = message
                .details
                .as_ref()
                .filter(|v| !v.is_null())
                .map(|v| pi_js_compat::js_json::from_value::<Details>(v).expect("persisted board details"));
            let turn = if d.as_ref().is_some_and(|d| d.current_turn == 'O') {
                js_format!("{} (Agent)", theme.fg(C::Warning, theme.bold("O")))
            } else {
                js_format!("{} (You)", theme.fg(C::Accent, theme.bold("X")))
            };
            let title = js_format!(
                "{}  {}  next: {}",
                theme.fg(C::Accent, theme.bold("Player X played")),
                theme.fg(C::Dim, "→"),
                turn
            );
            Some(component(Banner {
                title,
                details: d,
                expanded: options.expanded,
                theme: theme.clone(),
            }))
        }),
    )?;
    pi.register_message_renderer(
        OVER_TYPE,
        Arc::new(|message, _, theme| {
            let d = message
                .details
                .as_ref()
                .filter(|v| !v.is_null())
                .map(|v| pi_js_compat::js_json::from_value::<Details>(v).expect("persisted board details"));
            Some(component(GameOver {
                status: d.as_ref().map_or("draw", |d| d.status.as_str()).into(),
                details: d,
                theme: theme.clone(),
            }))
        }),
    )?;
    Ok(())
}
pub(super) fn render_tool_result(
    summary: JsString,
    result: &AgentToolResult,
    expanded: bool,
    theme: &Theme,
) -> ComponentRef {
    if let Some(details) = result_details(result).filter(|_| expanded) {
        return component(Banner {
            title: summary,
            details: Some(details),
            expanded: true,
            theme: theme.clone(),
        });
    }
    text_component(summary)
}

fn sgr(code: &str, text: &str) -> String {
    format!("\x1b[{code}m{text}\x1b[0m")
}
fn dim(text: &str) -> String {
    format!("\x1b[2m{text}\x1b[22m")
}
fn center(text: impl Into<JsString>, width: usize) -> JsString {
    let text = text.into();
    let len = visible_width(&text);
    if len >= width {
        return truncate_to_width(&text, width);
    }
    let padding = width - len;
    js_format!(
        "{}{}{}",
        " ".repeat(padding / 2),
        text,
        " ".repeat(padding - padding / 2)
    )
}
fn cell_color(board: &Board, win: &Option<[(usize, usize); 3]>, r: usize, c: usize) -> Option<&'static str> {
    if board[r][c] == ' ' {
        None
    } else if win.as_ref().is_some_and(|line| line.contains(&(r, c))) {
        Some("32")
    } else if board[r][c] == 'X' {
        Some("34")
    } else {
        Some("33")
    }
}
fn border_color(board: &Board, win: &Option<[(usize, usize); 3]>, cells: &[(usize, usize)]) -> Option<&'static str> {
    let colors = cells
        .iter()
        .filter_map(|&(r, c)| cell_color(board, win, r, c))
        .collect::<Vec<_>>();
    colors
        .first()
        .copied()
        .filter(|first| colors.iter().all(|color| color == first))
}
fn paint_border(text: &str, cursor: bool, agent: bool, color: Option<&str>) -> String {
    if cursor {
        sgr(if agent { "33;1" } else { "32;1" }, text)
    } else if let Some(color) = color {
        sgr(&format!("{color};1"), text)
    } else {
        dim(text)
    }
}
fn corner(r: usize, c: usize) -> &'static str {
    match (r, c) {
        (0, 0) => "┌",
        (0, 3) => "┐",
        (3, 0) => "└",
        (3, 3) => "┘",
        (0, _) => "┬",
        (3, _) => "┴",
        (_, 0) => "├",
        (_, 3) => "┤",
        _ => "┼",
    }
}
fn adjacent(r: usize, c: usize) -> Vec<(usize, usize)> {
    [(-1, -1), (-1, 0), (0, -1), (0, 0)]
        .into_iter()
        .filter_map(|(dr, dc)| {
            let (r, c) = (r as isize + dr, c as isize + dc);
            (r >= 0 && c >= 0 && r < 3 && c < 3).then_some((r as usize, c as usize))
        })
        .collect()
}
fn cell_content(board: &Board, win: &Option<[(usize, usize); 3]>, r: usize, c: usize, line: usize) -> String {
    let mark = board[r][c];
    if mark == ' ' || line != 1 {
        return " ".repeat(7);
    }
    let glyph = if mark == 'X' { "╳" } else { "◯" };
    let len = 7 - visible_width(glyph);
    let left = len / 2;
    format!(
        "{}{}{}",
        " ".repeat(left),
        sgr(&format!("{};1", cell_color(board, win, r, c).unwrap()), glyph),
        " ".repeat(len - left)
    )
}
fn render_board(board: &Board, width: usize, cursor: Option<(usize, usize, bool)>) -> Vec<JsString> {
    let win = win_line(board);
    let mut lines = vec![];
    for gr in [0, 1, 2, 3] {
        let row = render_horizontal_border(board, &win, cursor, gr);
        lines.push(center(&row, width));
        if gr == 3 {
            break;
        }
        for line in [0, 1, 2] {
            let row = render_cell_row(board, &win, cursor, gr, line);
            lines.push(center(&row, width));
        }
    }
    lines
}
fn render_horizontal_border(
    board: &Board,
    win: &Option<[(usize, usize); 3]>,
    cursor: Option<(usize, usize, bool)>,
    gr: usize,
) -> String {
    let mut row = String::new();
    for gc in [0, 1, 2, 3] {
        let highlight = cursor.is_some_and(|(r, c, _)| (gr == r || gr == r + 1) && (gc == c || gc == c + 1));
        let agent = cursor.is_some_and(|(_, _, agent)| agent);
        row += &paint_border(
            corner(gr, gc),
            highlight,
            agent,
            border_color(board, win, &adjacent(gr, gc)),
        );
        if gc == 3 {
            continue;
        }
        let cells = [gr.checked_sub(1).map(|r| (r, gc)), (gr < 3).then_some((gr, gc))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let highlight = cursor.is_some_and(|(r, c, _)| gc == c && (gr == r || gr == r + 1));
        row += &paint_border(&"─".repeat(7), highlight, agent, border_color(board, win, &cells));
    }
    row
}

fn render_cell_row(
    board: &Board,
    win: &Option<[(usize, usize); 3]>,
    cursor: Option<(usize, usize, bool)>,
    gr: usize,
    line: usize,
) -> String {
    let mut row = String::new();
    for gc in [0usize, 1, 2, 3] {
        let cells = [gc.checked_sub(1).map(|c| (gr, c)), (gc < 3).then_some((gr, gc))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let highlight = cursor.is_some_and(|(r, c, _)| gr == r && (gc == c || gc == c + 1));
        row += &paint_border(
            "│",
            highlight,
            cursor.is_some_and(|(_, _, agent)| agent),
            border_color(board, win, &cells),
        );
        if gc < 3 {
            row += &cell_content(board, win, gr, gc, line);
        }
    }
    row
}

pub(super) fn render_game(state: &State, width: usize) -> Vec<JsString> {
    let title = " Tic-Tac-Toe ";
    let fill = width.saturating_sub(visible_width(title));
    let d = &state.details;
    let mut lines = vec![
        JsString::from(
            sgr("2", &"─".repeat(fill / 2)) + &sgr("1", &sgr("34", title)) + &sgr("2", &"─".repeat(fill - fill / 2)),
        ),
        "".into(),
        center(game_status(d), width),
        "".into(),
        "".into(),
    ];
    let cursor = if d.status != "playing" {
        None
    } else if d.current_turn == 'X' {
        Some((state.user_row, state.user_col, false))
    } else {
        Some((d.agent_cursor_row, d.agent_cursor_col, true))
    };
    lines.extend(render_board(&d.board, width, cursor));
    lines.extend(["".into(), "".into()]);
    lines.extend([
        center(game_footer(d), width),
        "".into(),
        JsString::from(sgr("2", &"─".repeat(width))),
    ]);
    lines
}
fn game_status(d: &Details) -> String {
    if d.status != "playing" {
        match d.status.as_str() {
            "draw" => sgr("1", &sgr("33", "Draw!")),
            "win_X" => sgr("1", &sgr("32", "X wins!")),
            _ => sgr("1", &sgr("33", "O wins!")),
        }
    } else if d.current_turn == 'X' {
        format!(
            "Turn: {} (You)  {}  {} (Agent)",
            sgr("1", &sgr("34", "X")),
            sgr("2", "|"),
            sgr("1", &sgr("33", "O"))
        )
    } else {
        format!(
            "{} (You)  {}  Turn: {} (Agent)",
            sgr("34", "X"),
            sgr("2", "|"),
            sgr("1", &sgr("33", "O"))
        )
    }
}

fn game_footer(d: &Details) -> String {
    if d.status != "playing" {
        format!(
            "{} restart  {}  {}/{} quit",
            sgr("1", "R"),
            sgr("2", "|"),
            sgr("1", "Q"),
            sgr("1", "ESC")
        )
    } else if d.current_turn != 'X' {
        sgr("2", "Agent is thinking...")
    } else {
        format!(
            "{} move  {}  {} play  {}  {} quit",
            sgr("1", "←↑↓→"),
            sgr("2", "|"),
            sgr("1", "ENTER"),
            sgr("2", "|"),
            sgr("1", "ESC")
        )
    }
}

struct Banner {
    title: JsString,
    details: Option<Details>,
    expanded: bool,
    theme: Theme,
}
impl Component for Banner {
    fn invalidate(&mut self) {}
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let fill = width.saturating_sub(visible_width(&self.title) + 2);
        let mut lines = vec![js_format!(
            "{} {} {}",
            self.theme.fg(C::Dim, "─".repeat(fill / 2)),
            self.title,
            self.theme.fg(C::Dim, "─".repeat(fill - fill / 2))
        )];
        if let Some(d) = self.details.as_ref().filter(|_| self.expanded) {
            lines.push("".into());
            lines.extend(render_board(&d.board, width, None));
        }
        lines
    }
}
struct GameOver {
    status: String,
    details: Option<Details>,
    theme: Theme,
}
impl Component for GameOver {
    fn invalidate(&mut self) {}
    fn render(&mut self, width: usize) -> Vec<JsString> {
        let hr = self.theme.fg(C::Dim, "─".repeat(width));
        let (title, sub) = match self.status.as_str() {
            "win_X" => (
                self.theme.bold(self.theme.fg(C::Accent, "★ Player X wins ★")),
                "You beat the agent.",
            ),
            "win_O" => (
                self.theme.bold(self.theme.fg(C::Warning, "★ Player O wins ★")),
                "The agent beat you.",
            ),
            "draw" => (self.theme.bold(self.theme.fg(C::Muted, "— Draw —")), "No winner."),
            _ => (self.theme.bold("Game over"), ""),
        };
        let mut lines = vec![hr.clone(), "".into()];
        for text in [title, self.theme.fg(C::Dim, sub)] {
            lines.push(JsString::from(" ".repeat(width.saturating_sub(visible_width(&text)) / 2)) + &text);
        }
        lines.push("".into());
        if let Some(d) = &self.details {
            lines.extend(render_board(&d.board, width, None));
            lines.push("".into());
        }
        lines.push(hr);
        lines
    }
}
