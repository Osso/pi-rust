//! Opt-in native tic-tac-toe. Register its factory explicitly; never loaded by default.
use pi_agent_core::{AgentToolResult, harness::types::ToolExecutionMode};
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_coding_agent::core::extensions::*;
use pi_coding_agent::modes::interactive::theme::ThemeColor as C;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_tui::{
    Text,
    keys::matches_key,
    tui::{ComponentRef, component},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::{Arc, Mutex};

#[path = "tic_tac_toe/render.rs"]
mod render;
use render::{register_game_renderers, render_game, render_tool_result};

const SAVE_TYPE: &str = "tic-tac-toe-save";
const MOVE_TYPE: &str = "tic-tac-toe-move";
const OVER_TYPE: &str = "tic-tac-toe-game-over";
type Board = [[char; 3]; 3];
const WIN_LINES: [[(usize, usize); 3]; 8] = [
    [(0, 0), (0, 1), (0, 2)],
    [(1, 0), (1, 1), (1, 2)],
    [(2, 0), (2, 1), (2, 2)],
    [(0, 0), (1, 0), (2, 0)],
    [(0, 1), (1, 1), (2, 1)],
    [(0, 2), (1, 2), (2, 2)],
    [(0, 0), (1, 1), (2, 2)],
    [(0, 2), (1, 1), (2, 0)],
];
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    board: Board,
    agent_cursor_row: usize,
    agent_cursor_col: usize,
    status: String,
    current_turn: char,
}
#[derive(Clone)]
struct State {
    details: Details,
    user_row: usize,
    user_col: usize,
}
impl Default for State {
    fn default() -> Self {
        Self {
            details: Details {
                board: [[' '; 3]; 3],
                agent_cursor_row: 0,
                agent_cursor_col: 0,
                status: "playing".into(),
                current_turn: 'X',
            },
            user_row: 1,
            user_col: 1,
        }
    }
}
struct Game {
    state: Arc<Mutex<State>>,
    active: bool,
    component: Option<Arc<Mutex<ComponentData>>>,
}
impl Default for Game {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(State::default())),
            active: false,
            component: None,
        }
    }
}
type SharedGame = Arc<Mutex<Game>>;
struct ComponentData {
    state: Arc<Mutex<State>>,
    tui: ExtensionUiTui,
    version: u64,
    cached_version: Option<u64>,
    cached_width: usize,
    cached_lines: Vec<JsString>,
}
struct GameComponent {
    data: Arc<Mutex<ComponentData>>,
    game: SharedGame,
    api: ExtensionApi,
    done: ExtensionUiDone,
}
fn current_state(game: &SharedGame) -> Arc<Mutex<State>> {
    game.lock().unwrap().state.clone()
}
fn details(game: &SharedGame) -> Details {
    current_state(game).lock().unwrap().details.clone()
}
fn update_component(game: &SharedGame) {
    let (state, component) = {
        let game = game.lock().unwrap();
        (game.state.clone(), game.component.clone())
    };
    if let Some(component) = component {
        let mut component = component.lock().unwrap();
        component.state = state;
        component.version += 1;
        component.tui.request_render();
    }
}
fn persist(api: &ExtensionApi, game: &SharedGame) -> Result<(), HandlerError> {
    api.append_entry(&JsString::from(SAVE_TYPE), Some(JsValue::from(json!(details(game)))))
}
fn win_line(board: &Board) -> Option<[(usize, usize); 3]> {
    WIN_LINES.into_iter().find(|line| {
        let mark = board[line[0].0][line[0].1];
        mark != ' ' && line.iter().all(|&(r, c)| board[r][c] == mark)
    })
}
fn check_win(board: &Board) -> String {
    if let Some(line) = win_line(board) {
        return if board[line[0].0][line[0].1] == 'X' {
            "win_X"
        } else {
            "win_O"
        }
        .into();
    }
    if board.iter().flatten().all(|&mark| mark != ' ') {
        "draw"
    } else {
        "playing"
    }
    .into()
}
fn board_ascii(d: &Details) -> String {
    d.board
        .iter()
        .enumerate()
        .map(|(r, row)| {
            row.iter()
                .enumerate()
                .map(|(c, &mark)| {
                    let cursor = r == d.agent_cursor_row && c == d.agent_cursor_col;
                    match (mark, cursor) {
                        (' ', true) => format!("<[{r},{c}]>"),
                        (' ', false) => format!(" [{r},{c}] "),
                        (_, true) => format!("   <{mark}>   "),
                        (_, false) => format!("    {mark}    "),
                    }
                })
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect::<Vec<_>>()
        .join("\n---------+---------+---------\n")
}
fn restore(game: &SharedGame, ctx: &ExtensionContext) -> Result<(), HandlerError> {
    let entries = ctx.session_manager()?.get_branch(None);
    let mut state = State::default();
    for entry in entries {
        let entry = serde_json::to_value(entry).map_err(|e| HandlerError::new(e.to_string()))?;
        let msg = &entry["message"];
        if msg["role"] != "toolResult"
            || !matches!(msg["toolName"].as_str(), Some("tic_tac_toe" | "tic_tac_toe_see_board"))
            || msg["details"].is_null()
        {
            continue;
        }
        state.details = serde_json::from_value(msg["details"].clone()).map_err(|e| HandlerError::new(e.to_string()))?;
    }
    let mut game = game.lock().unwrap();
    game.state = Arc::new(Mutex::new(state));
    game.active = false;
    Ok(())
}
fn send_over(api: &ExtensionApi, game: &SharedGame) -> Result<(), HandlerError> {
    let d = details(game);
    let label = match d.status.as_str() {
        "win_X" => "Player X (human) wins",
        "win_O" => "Player O (agent) wins",
        "draw" => "Draw",
        _ => "Game over",
    };
    api.send_message(
        CustomMessagePayload {
            custom_type: OVER_TYPE.into(),
            content: CustomMessageContent::Text(JsString::from(format!("Game over: {label}."))),
            display: true,
            details: Some(JsValue::from(json!(d))),
        },
        None,
    )
}
fn user_play(api: &ExtensionApi, game: &SharedGame, row: usize, col: usize) -> Result<(), HandlerError> {
    {
        let state = current_state(game);
        let mut state = state.lock().unwrap();
        let d = &mut state.details;
        d.board[row][col] = 'X';
        d.status = check_win(&d.board);
        if d.status == "playing" {
            d.current_turn = 'O';
        }
    }
    update_component(game);
    persist(api, game)?;
    let d = details(game);
    if d.status != "playing" {
        send_over(api, game)?;
        game.lock().unwrap().active = false;
        return Ok(());
    }
    let board = board_ascii(&d);
    let (r, c) = (d.agent_cursor_row, d.agent_cursor_col);
    api.send_message(CustomMessagePayload {custom_type:MOVE_TYPE.into(),display:true,details:Some(JsValue::from(json!(d))),content:CustomMessageContent::Text(JsString::from(format!(
        "Player X played at (row={row}, col={col}). It is now Player O's turn.\n\nBoard (your cursor marked with <>):\n{board}\n\nYour cursor is at (row={r}, col={c}). Decide your target cell, then emit every move_* and the final play as separate tic_tac_toe tool calls in THIS response."
    )))},Some(SendMessageOptions {trigger_turn:Some(true),..Default::default()}))
}
impl GameComponent {
    fn close(&self) {
        let mut game = self.game.lock().unwrap();
        game.component = None;
        game.active = false;
        drop(game);
        self.done.call(None);
    }
}
impl ExtensionUiComponent for GameComponent {
    fn render(&self, width: usize) -> Vec<pi_js_compat::js_json::JsString> {
        let mut data = self.data.lock().unwrap();
        if data.cached_width == width && data.cached_version == Some(data.version) {
            return data.cached_lines.clone().into_iter().collect::<Vec<_>>();
        }
        let state = data.state.lock().unwrap().clone();
        let lines = render_game(&state, width);
        data.cached_width = width;
        data.cached_version = Some(data.version);
        data.cached_lines = lines.clone();
        lines.into_iter().collect::<Vec<_>>()
    }
    fn handle_input(&self, key: &pi_js_compat::js_json::JsString) {
        if matches_key(key, "escape") || (key == "q" || key == "Q") {
            self.close();
            return;
        }
        let mut data = self.data.lock().unwrap();
        let state = data.state.clone();
        let mut state = state.lock().unwrap();
        if state.details.status != "playing" {
            drop(state);
            drop(data);
            if key == "r" || key == "R" {
                self.close();
            }
            return;
        }
        if state.details.current_turn != 'X' {
            return;
        }
        let moved = move_user_cursor(&mut state, key);
        let play =
            (matches_key(key, "return") || key == " ") && state.details.board[state.user_row][state.user_col] == ' ';
        let (row, col) = (state.user_row, state.user_col);
        if moved {
            data.version += 1;
            data.tui.request_render();
        }
        drop(state);
        drop(data);
        if play {
            user_play(&self.api, &self.game, row, col).unwrap_or_else(|e| panic!("tic-tac-toe input: {e}"));
        }
    }
    fn invalidate(&self) {
        self.data.lock().unwrap().cached_width = 0;
    }
}
fn move_user_cursor(state: &mut State, key: &JsString) -> bool {
    if matches_key(key, "up") && state.user_row > 0 {
        state.user_row -= 1;
    } else if matches_key(key, "down") && state.user_row < 2 {
        state.user_row += 1;
    } else if matches_key(key, "left") && state.user_col > 0 {
        state.user_col -= 1;
    } else if matches_key(key, "right") && state.user_col < 2 {
        state.user_col += 1;
    } else {
        return false;
    }
    true
}

fn text_result(text: String, d: Details) -> AgentToolResult {
    AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: Some(JsValue::from(json!(d))),
        is_error: None,
        terminate: None,
    }
}
fn move_cursor(d: &mut Details, action: &JsString) -> String {
    let direction = match action {
        action if action == "move_up" => {
            d.agent_cursor_row = d.agent_cursor_row.saturating_sub(1);
            "up"
        }
        action if action == "move_down" => {
            d.agent_cursor_row = (d.agent_cursor_row + 1).min(2);
            "down"
        }
        action if action == "move_left" => {
            d.agent_cursor_col = d.agent_cursor_col.saturating_sub(1);
            "left"
        }
        action if action == "move_right" => {
            d.agent_cursor_col = (d.agent_cursor_col + 1).min(2);
            "right"
        }
        _ => unreachable!("validated action"),
    };
    format!(
        "Moved {direction}. Cursor: ({}, {})",
        d.agent_cursor_row, d.agent_cursor_col
    )
}
fn agent_play(d: &mut Details) -> Result<String, HandlerError> {
    if d.status != "playing" {
        return Err(HandlerError::new(format!("Game is over ({}).", d.status)));
    }
    if d.current_turn != 'O' {
        return Err(HandlerError::new("It is not your turn."));
    }
    let (r, c) = (d.agent_cursor_row, d.agent_cursor_col);
    if d.board[r][c] != ' ' {
        return Err(HandlerError::new(format!(
            "Cell ({r},{c}) is already {}. Your cursor is still at ({r},{c}). Move to an empty cell and retry play.",
            d.board[r][c]
        )));
    }
    d.board[r][c] = 'O';
    d.status = check_win(&d.board);
    d.agent_cursor_row = 0;
    d.agent_cursor_col = 0;
    let suffix = match d.status.as_str() {
        "playing" => {
            d.current_turn = 'X';
            "Cursor reset to (0,0). Your turn, X!"
        }
        "win_O" => "Player O wins!",
        "draw" => "It's a draw!",
        _ => "",
    };
    Ok(if suffix.is_empty() {
        format!("Placed O at ({r},{c}).")
    } else {
        format!("Placed O at ({r},{c}). {suffix}")
    })
}
async fn execute_action(
    api: &ExtensionApi,
    game: &SharedGame,
    action: &JsString,
) -> Result<AgentToolResult, HandlerError> {
    if action != "play" {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    let (result, occupied) = {
        let state = current_state(game);
        let mut state = state.lock().unwrap();
        let d = &mut state.details;
        let occupied = action == "play"
            && d.status == "playing"
            && d.current_turn == 'O'
            && d.board[d.agent_cursor_row][d.agent_cursor_col] != ' ';
        let result = if action == "play" {
            agent_play(d)
        } else {
            Ok(move_cursor(d, action))
        };
        (result, occupied)
    };
    if let Err(error) = result {
        if occupied {
            update_component(game);
            persist(api, game)?;
        }
        return Err(error);
    }
    if action == "play" && matches!(details(game).status.as_str(), "win_O" | "draw") {
        game.lock().unwrap().active = false;
        send_over(api, game)?;
    }
    update_component(game);
    persist(api, game)?;
    Ok(text_result(result.unwrap(), details(game)))
}
fn see_board(game: &SharedGame) -> AgentToolResult {
    let d = details(game);
    let board = board_ascii(&d);
    let turn = if d.current_turn == 'O' {
        "Player O (you)"
    } else {
        "Player X"
    };
    let text = format!(
        "Board (your cursor marked with <>):\n{board}\n\nYour cursor: (row={}, col={})\nStatus: {}\nTurn: {turn}",
        d.agent_cursor_row, d.agent_cursor_col, d.status
    );
    text_result(text, d)
}
fn text_component(text: JsString) -> ComponentRef {
    component(Text::new(text, 0, 0))
}
fn first_text(result: &AgentToolResult) -> JsString {
    match result.content.first() {
        Some(TextOrImageContent::Text(t)) => t.text.clone(),
        _ => JsString::default(),
    }
}
fn result_details(result: &AgentToolResult) -> Option<Details> {
    result
        .details
        .as_ref()
        .filter(|v| !v.is_null())
        .map(|v| pi_js_compat::js_json::from_value(v).expect("persisted board details"))
}

pub fn tic_tac_toe_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let game = Arc::new(Mutex::new(Game::default()));
    register_game_lifecycle(pi, &game)?;
    register_game_renderers(pi)?;
    register_game_command(pi, &game)?;
    register_action_tool(pi, &game)?;
    register_see_board_tool(pi, game)
}
fn register_action_tool(pi: &ExtensionApi, game: &SharedGame) -> Result<(), HandlerError> {
    let state = game.clone();
    let api = pi.clone();
    pi.register_tool(ToolDefinition {
        name:"tic_tac_toe".into(),label:"Tic-Tac-Toe".into(),description:ACTION_DESCRIPTION.into(),
        prompt_snippet:Some("Play a tic-tac-toe action (move_up/down/left/right or play) as Player O".into()),
        prompt_guidelines:Some(vec!["When it is your tic-tac-toe turn, decide the target cell first, then emit every move_* plus the final play as separate tic_tac_toe tool calls in a SINGLE assistant response. Never split them across responses or wait for intermediate results.".into(),"Never ask the user for the board. The board and your cursor position are included in the user's move message; use tic_tac_toe_see_board if you need them restated.".into()]),
        parameters:json!({"type":"object","properties":{"action":{"type":"string","enum":["move_up","move_down","move_left","move_right","play"],"description":"The single action to perform this call. Emit multiple tic_tac_toe calls in one response to string actions together."}},"required":["action"]}),
        approval_required:None,approval_kind:None,render_shell:None,prepare_arguments:None,prepare_execution:None,execution_mode:Some(ToolExecutionMode::Sequential),
        execute:Arc::new(move|_,params,_,_,_| {let game=state.clone();let api=api.clone();Box::pin(async move{execute_action(&api,&game,params["action"].as_string().expect("validated action")).await})}),
        render_call:Some(infallible_render_call(|args,theme,_|text_component(theme.fg(C::ToolTitle,theme.bold("tic_tac_toe "))+&theme.fg(C::Muted,args["action"].as_string().unwrap_or(&JsString::from("")))))),
        render_result:Some(infallible_render_result(|result,options,theme,context| {
            let prefix=if context.is_error {theme.fg(C::Error,"✗ ")} else {theme.fg(C::Success,"✓ ")};
            let summary=prefix+&theme.fg(C::Muted,first_text(result));
            render_tool_result(summary,result,options.expanded,theme)
        })),
    })
}
fn register_see_board_tool(pi: &ExtensionApi, game: SharedGame) -> Result<(), HandlerError> {
    pi.register_tool(ToolDefinition {
        name:"tic_tac_toe_see_board".into(),label:"See Board".into(),description:"Return the current tic-tac-toe board state and YOUR cursor position (Player O). Takes no arguments. Use this if you need the current state restated mid-turn (for example after a failed play). The user's cursor is never exposed.".into(),
        prompt_snippet:Some("Inspect the tic-tac-toe board and your cursor".into()),prompt_guidelines:None,
        parameters:json!({"type":"object","properties":{}}),approval_required:None,approval_kind:None,render_shell:None,prepare_arguments:None,prepare_execution:None,execution_mode:None,
        execute:Arc::new(move|_,_,_,_,_| {let game=game.clone();Box::pin(async move{Ok(see_board(&game))})}),
        render_call:Some(infallible_render_call(|_,theme,_|text_component(theme.fg(C::ToolTitle,theme.bold("tic_tac_toe_see_board"))))),
        render_result:Some(infallible_render_result(|result,options,theme,_| {
            let d=result_details(result);
            let (r,c)=d.as_ref().map_or((0,0),|d|(d.agent_cursor_row,d.agent_cursor_col));
            let summary=theme.fg(C::Success,"✓ ")+&theme.fg(C::Muted,format!("cursor ({r},{c})"));
            render_tool_result(summary,result,options.expanded,theme)
        })),
    })
}
fn register_game_command(pi: &ExtensionApi, game: &SharedGame) -> Result<(), HandlerError> {
    let state = game.clone();
    let api = pi.clone();
    pi.register_command(
        "tic-tac-toe",
        Some("Play tic-tac-toe against the agent".into()),
        None,
        Arc::new(move |_, ctx| {
            let game = state.clone();
            let api = api.clone();
            Box::pin(async move { open_game(api, game, ctx).await })
        }),
    )?;
    Ok(())
}

async fn open_game(api: ExtensionApi, game: SharedGame, ctx: ExtensionCommandContext) -> Result<(), HandlerError> {
    if ctx.mode()? != ExtensionMode::Tui {
        ctx.ui()?.notify(
            &JsString::from("Tic-tac-toe requires interactive mode"),
            Some(NotifyType::Error),
        )?;
        return Ok(());
    }
    restore(&game, &ctx)?;
    if details(&game).status != "playing" {
        *current_state(&game).lock().unwrap() = State::default();
    }
    game.lock().unwrap().active = true;
    api.set_session_name(&JsString::from("Tic-Tac-Toe"), None)?;
    ctx.ui()?
        .custom(
            Arc::new(move |context, done| {
                pi_coding_agent::core::extensions::ready_custom_component(Box::new(mount_game_component(
                    &game,
                    &api,
                    context.tui,
                    done,
                )))
            }),
            None,
        )
        .await?;
    Ok(())
}
fn mount_game_component(
    game: &SharedGame,
    api: &ExtensionApi,
    tui: ExtensionUiTui,
    done: ExtensionUiDone,
) -> GameComponent {
    let data = Arc::new(Mutex::new(ComponentData {
        state: current_state(game),
        tui,
        version: 0,
        cached_version: None,
        cached_width: 0,
        cached_lines: vec![],
    }));
    game.lock().unwrap().component = Some(data.clone());
    GameComponent {
        data,
        game: game.clone(),
        api: api.clone(),
        done,
    }
}

fn register_game_lifecycle(pi: &ExtensionApi, game: &SharedGame) -> Result<(), HandlerError> {
    let state = game.clone();
    pi.on_session_start(
        move |_: SessionStartEvent, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let state = state.clone();
            Box::pin(async move {
                restore(&state, &ctx)?;
                Ok(None)
            })
        },
    )?;
    let state = game.clone();
    pi.on_session_tree(
        move |_: SessionTreeEvent, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let state = state.clone();
            Box::pin(async move {
                restore(&state, &ctx)?;
                Ok(None)
            })
        },
    )?;
    register_game_prompt(pi, game)
}
fn register_game_prompt(pi: &ExtensionApi, game: &SharedGame) -> Result<(), HandlerError> {
    let state = game.clone();
    pi.on_before_agent_start(
        move |event: BeforeAgentStartEvent,
              _: ExtensionContext|
              -> BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>> {
            let state = state.clone();
            Box::pin(async move {
                if !state.lock().unwrap().active {
                    return Ok(None);
                }
                Ok(Some(BeforeAgentStartEventResult {
                    system_prompt: Some(event.system_prompt + INSTRUCTIONS),
                    ..Default::default()
                }))
            })
        },
    )?;
    Ok(())
}

const ACTION_DESCRIPTION: &str = "Execute ONE tic-tac-toe action as Player O. `action` is exactly one of: move_up, move_down, move_left, move_right (move YOUR cursor one cell, clamped at edges), or play (place O under YOUR cursor; errors if the cell is not empty). There is no batched form. To play at (r, c) from your current cursor (r0, c0), emit the required move_down/move_up and move_right/move_left calls, then play, all as separate tool_use blocks in the SAME assistant response. Do not split the sequence across responses and do not wait for a result before emitting the next call. Your cursor position persists between turns and is reset to (0,0) only after a successful play.";
const INSTRUCTIONS: &str = include_str!("tic_tac_toe_instructions.txt");
