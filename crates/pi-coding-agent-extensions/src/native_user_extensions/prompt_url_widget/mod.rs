//! Native port of the local `.pi/extensions/prompt-url-widget.ts`.
mod metadata;
mod widget;

use std::sync::{Arc, LazyLock};

use pi_ai::types::{TextOrImageContent, UserContent};
use pi_js_compat::{js_format, js_json::JsString, js_regex::JsRegex};

use crate::core::extensions::types::{
    BeforeAgentStartEvent, BeforeAgentStartEventResult, BoxFuture, ExtensionApi, ExtensionContext, HandlerError,
    SessionStartEvent,
};
use metadata::Metadata;

#[derive(Clone, Copy)]
enum Kind {
    Pr,
    Issue,
    Advisory,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Pr => "PR",
            Self::Issue => "Issue",
            Self::Advisory => "Advisory",
        }
    }
}

const WIDGET_KEY: &str = "prompt-url";

struct PromptMatch {
    kind: Kind,
    target: JsString,
}

static PATTERNS: LazyLock<[(Kind, JsRegex); 3]> = LazyLock::new(|| {
    [
        (Kind::Pr, r"^\s*You are given one or more GitHub PR URLs:\s*(\S+)"),
        (Kind::Issue, r"^\s*Analyze GitHub issue\(s\):\s*(\S+)"),
        (
            Kind::Advisory,
            r"^\s*Update a GitHub security advisory for publication:\s*(\S+)",
        ),
    ]
    .map(|(kind, pattern)| {
        (
            kind,
            JsRegex::with_flags(pattern, "im").expect("literal prompt pattern"),
        )
    })
});

fn extract(prompt: &JsString) -> Option<PromptMatch> {
    PATTERNS.iter().find_map(|(kind, pattern)| {
        let target = pattern.captures(prompt)?.get(1)?.text();
        Some(PromptMatch { kind: *kind, target })
    })
}

fn user_text(content: &UserContent) -> JsString {
    match content {
        UserContent::Text(text) => text.clone(),
        UserContent::Blocks(blocks) => JsString::join(
            blocks.iter().filter_map(|block| match block {
                TextOrImageContent::Text(text) => Some(&text.text),
                TextOrImageContent::Image(_) => None,
            }),
            "\n",
        ),
    }
}

fn rebuild(pi: &ExtensionApi, ctx: ExtensionContext) -> Result<(), HandlerError> {
    if !ctx.has_ui()? {
        return Ok(());
    }
    let entries = ctx.session_manager()?.get_entries();
    let latest = entries.iter().rev().find_map(|entry| {
        let entry = entry.as_message()?;
        let user = entry.message.as_user()?;
        extract(&user_text(&user.content))
    });
    match latest {
        Some(prompt) => update(pi, ctx, prompt),
        None => Ok(ctx.ui()?.set_widget(&WIDGET_KEY.into(), None, None)?),
    }
}

fn desired_name(prompt: &PromptMatch, meta: &Metadata, current: Option<JsString>) -> Option<JsString> {
    let label = prompt.kind.label();
    let display = meta.display_url.as_ref().unwrap_or(&prompt.target);
    let fallback = js_format!("{}: {}", label, &prompt.target);
    let display_fallback = js_format!("{}: {}", label, display);
    let current = current.unwrap_or_default().trim();
    let generated = [&prompt.target, &fallback, &display_fallback].contains(&&current);
    if !current.is_empty() && !generated {
        return None;
    }
    let title = meta.title.as_ref().map(JsString::trim).filter(|s| !s.is_empty());
    Some(match title {
        Some(title) => js_format!("{}: {} ({})", label, title, display),
        None => display_fallback,
    })
}

fn display(
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
    prompt: &PromptMatch,
    meta: Metadata,
) -> Result<(), HandlerError> {
    let target = prompt.target.clone();
    let content = Arc::new(meta);
    let widget_content = content.clone();
    ctx.ui()?.set_widget_component(
        &WIDGET_KEY.into(),
        Some(Arc::new(move |input| {
            widget::create(&target, &widget_content, input.theme)
        })),
        None,
    );
    if let Some(name) = desired_name(prompt, &content, pi.get_session_name()?) {
        pi.set_session_name(&name, None)?;
    }
    Ok(())
}

fn update(pi: &ExtensionApi, ctx: ExtensionContext, prompt: PromptMatch) -> Result<(), HandlerError> {
    display(pi, &ctx, &prompt, Metadata::default())?;
    let cwd = ctx.cwd()?;
    let pi = pi.clone();
    tokio::spawn(async move {
        let metadata = metadata::fetch(&pi, &cwd, &prompt).await;
        display(&pi, &ctx, &prompt, metadata)
            .unwrap_or_else(|err| crate::utils::uncaught::throw_callback_uncaught(err.into()));
    });
    Ok(())
}

pub fn extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let api = pi.clone();
    pi.on_before_agent_start(
        move |event: BeforeAgentStartEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<BeforeAgentStartEventResult>, HandlerError>> {
            let api = api.clone();
            Box::pin(async move {
                if ctx.has_ui()?
                    && let Some(prompt) = extract(&event.prompt)
                {
                    update(&api, ctx, prompt)?;
                }
                Ok(None)
            })
        },
    )?;
    let api = pi.clone();
    pi.on_session_start(
        move |_: SessionStartEvent, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            Box::pin(std::future::ready(rebuild(&api, ctx).map(|()| None)))
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod fixture_cases;
#[cfg(test)]
mod tests;
