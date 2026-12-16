//! Native Muse Code subscription transport.
mod mcp;
mod msp;
mod output;
mod registration;
#[cfg(test)]
mod roundtrip;
#[cfg(test)]
mod tests;

use msp::{Config, Host};
use output::Output;
use pi_ai::{
    request::SimpleStreamOptions,
    types::{AssistantMessage, AssistantMessageEvent, Context, Message, TextOrImageContent, UserContent},
    utils::event_stream::{AssistantMessageEventStream, create_assistant_message_event_stream},
};
use pi_js_compat::js_json::JsString;
pub use registration::factory;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Session {
    host: Host,
    id: String,
    key: JsString,
    cwd: PathBuf,
    context: Context,
    pending: Option<Box<mcp::Call>>,
    last_used: Instant,
}

impl Session {
    fn matches(&self, cwd: &PathBuf, model: &str, context: &Context) -> bool {
        let Some(Message::Assistant(last)) = self.context.messages.last() else {
            return false;
        };
        self.cwd == *cwd
            && last.model == model
            && self.context.system_prompt == context.system_prompt
            && self.context.tools == context.tools
            && context.messages.starts_with(&self.context.messages)
    }
    async fn step(&mut self, context: Context, options: &SimpleStreamOptions, out: &mut Output) -> Result<()> {
        let added = &context.messages[self.context.messages.len()..];
        if let Some(call) = self.pending.take() {
            let result = added
                .iter()
                .find_map(|m| match m {
                    Message::ToolResult(r) if r.tool_call_id == call.tool.id => Some(r),
                    _ => None,
                })
                .ok_or("missing Pi tool result for open call")?;
            call.reply
                .send(json!({"content":result.content,"isError":result.is_error}))
                .map_err(|_| "Muse closed the tool call")?;
        } else {
            let input = turn_input(added)?;
            let effort = options.reasoning.map(|r| json!(r)).unwrap_or(json!("none"));
            self.host
                .command(
                    "turn/start",
                    json!({"sessionId":self.id,"input":input,"reasoningEffort":effort}),
                )
                .await?;
        }
        self.receive(out).await?;
        self.context = context;
        self.context
            .messages
            .push(Message::Assistant(Box::new(out.message.clone())));
        self.last_used = Instant::now();
        Ok(())
    }
    async fn receive(&mut self, out: &mut Output) -> Result<()> {
        loop {
            match self.host.next().await? {
                msp::Event::Call(call) => {
                    out.tool(call.tool.clone());
                    self.pending = Some(call);
                    break;
                }
                msp::Event::Message(msg) => {
                    if out.notify(msg)? {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

fn turn_input(messages: &[Message]) -> Result<Vec<Value>> {
    let split = messages
        .iter()
        .rposition(|m| !matches!(m, Message::User(_)))
        .map_or(0, |i| i + 1);
    let (history, current) = messages.split_at(split);
    let mut input = Vec::new();
    if !history.is_empty() {
        let text = format!(
            "<conversation_history>\n{}\n</conversation_history>",
            serde_json::to_string(history)?
        );
        input.push(json!({"type":"text","text":text}));
    }
    for message in current {
        let Message::User(user) = message else { unreachable!() };
        match &user.content {
            UserContent::Text(text) => input.push(json!({"type":"text","text":text})),
            UserContent::Blocks(blocks) => input.extend(blocks.iter().map(|block| match block {
                TextOrImageContent::Text(t) => json!({"type":"text","text":t.text}),
                TextOrImageContent::Image(i) => json!({"type":"image","mediaType":i.mime_type,"base64Data":i.data}),
            })),
        }
    }
    Ok(input)
}

struct Bridge {
    config: Config,
    sessions: Mutex<Vec<Session>>,
}
impl Bridge {
    fn new(config: Config) -> Arc<Self> {
        Arc::new(Self {
            config,
            sessions: Mutex::default(),
        })
    }
    fn stream(
        self: &Arc<Self>,
        model: String,
        context: Context,
        options: SimpleStreamOptions,
    ) -> AssistantMessageEventStream {
        let bridge = self.clone();
        let (sender, stream) = create_assistant_message_event_stream();
        tokio::spawn(async move {
            let message = AssistantMessage::empty("muse", "muse", model, pi_ai::request::now_millis() as f64);
            sender.push(AssistantMessageEvent::Start {
                partial: message.clone(),
            });
            let mut output = Output { sender, message };
            let signal = options.stream.request.signal.clone().unwrap_or_default();
            let result = tokio::select! {
                _=signal.wait()=>Err("aborted".into()),
                result=bridge.request(context,options,&mut output)=>result,
            };
            output.finish(result, signal.aborted());
        });
        stream
    }
    fn agent_end(&self, key: &JsString) {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|s| s.key != *key || s.pending.is_none());
    }
    fn take(&self, key: &JsString) -> Option<Session> {
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let index = sessions.iter().position(|s| s.key == *key)?;
        Some(sessions.remove(index))
    }
    fn park(self: &Arc<Self>, session: Session) {
        let mut sessions = self.sessions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if sessions.len() >= self.config.max_sessions {
            sessions.remove(0);
        }
        let idle = Duration::from_secs(u64::from(self.config.idle_minutes) * 60);
        let expires = session.last_used + idle;
        sessions.push(session);
        let bridge = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep_until(expires).await;
            if let Some(bridge) = bridge.upgrade() {
                bridge
                    .sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|s| s.pending.is_some() || s.last_used.elapsed() < idle);
            }
        });
    }
    async fn request(self: &Arc<Self>, context: Context, options: SimpleStreamOptions, out: &mut Output) -> Result<()> {
        let cwd = PathBuf::from(
            options
                .stream
                .cwd
                .as_ref()
                .ok_or("missing working directory")?
                .to_utf8()?,
        );
        let key = options.stream.session_id.clone().unwrap_or_default();
        let reusable = !key.is_empty() && context.tools.as_ref().is_some_and(|t| !t.is_empty());
        let cached = reusable
            .then(|| self.take(&key))
            .flatten()
            .filter(|s| s.matches(&cwd, &out.message.model, &context));
        let mut session = if let Some(session) = cached {
            session
        } else {
            self.start(key, cwd, &context, &out.message.model).await?
        };
        session.step(context, &options, out).await?;
        if reusable {
            self.park(session);
        }
        Ok(())
    }
    async fn start(&self, key: JsString, cwd: PathBuf, context: &Context, model: &str) -> Result<Session> {
        let mut host = Host::spawn(&self.config, &cwd, context).await?;
        let start = host
            .command(
                "session/start",
                json!({"workspaceRoot":cwd,"modelId":model,"approvalMode":"allowAll"}),
            )
            .await?;
        let id = start["session"]["sessionId"]
            .as_str()
            .ok_or("missing Muse session id")?
            .to_owned();
        Ok(Session {
            host,
            id,
            key,
            cwd,
            context: Context {
                messages: vec![],
                tools: None,
                system_prompt: None,
            },
            pending: None,
            last_used: Instant::now(),
        })
    }
}
