//! Opt-in native `project-trust.ts`; runs before session initialization.
use pi_coding_agent::core::extensions::*;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;

pub fn project_trust_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.on_project_trust(
        |event: ProjectTrustEvent,
         ctx: ProjectTrustContext|
         -> BoxFuture<'static, Result<ProjectTrustEventResult, HandlerError>> {
            Box::pin(async move { request_project_trust(event, ctx).await })
        },
    )?;
    pi.on_session_start(
        |_: SessionStartEvent, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            Box::pin(async move {
                ctx.ui()?.notify(
                    &js_format!("project-trust example loaded after trust resolution in {}", ctx.cwd()?),
                    Some(NotifyType::Info),
                )?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

async fn request_project_trust(
    event: ProjectTrustEvent,
    ctx: ProjectTrustContext,
) -> Result<ProjectTrustEventResult, HandlerError> {
    let mode = serde_json::to_value(ctx.mode).map_err(|e| HandlerError::new(e.to_string()))?;
    ctx.ui.notify(
        &js_format!(
            "project_trust fired for {} (mode: {}, load: 1)",
            event.cwd,
            mode.as_str().unwrap()
        ),
        Some(NotifyType::Info),
    )?;
    if !ctx.has_ui {
        return Ok(trust_decision(None));
    }
    let choice = select_trust_choice(&ctx, &event.cwd).await?;
    if choice
        .as_ref()
        .is_some_and(|choice| choice == "Trust with note and remember")
    {
        request_trust_note(&ctx).await?;
    }
    Ok(trust_decision(choice.as_ref()))
}

async fn select_trust_choice(ctx: &ProjectTrustContext, cwd: &JsString) -> Result<Option<JsString>, HandlerError> {
    let choices = [
        "Trust and remember",
        "Trust with note and remember",
        "Trust this session",
        "Do not trust this session",
        "Let built-in prompt decide",
    ]
    .map(str::to_owned);
    Ok(ctx
        .ui
        .select(
            &js_format!("Project trust for:\n{}", cwd),
            &choices.iter().map(JsString::from).collect::<Vec<_>>(),
            None,
        )
        .await?)
}

fn trust_decision(choice: Option<&JsString>) -> ProjectTrustEventResult {
    let (trusted, remember) = match choice {
        Some(choice) if choice == "Trust with note and remember" || choice == "Trust and remember" => {
            (ProjectTrustEventDecision::Yes, Some(true))
        }
        Some(choice) if choice == "Trust this session" => (ProjectTrustEventDecision::Yes, None),
        Some(choice) if choice == "Do not trust this session" => (ProjectTrustEventDecision::No, None),
        _ => (ProjectTrustEventDecision::Undecided, None),
    };
    ProjectTrustEventResult { trusted, remember }
}

async fn request_trust_note(ctx: &ProjectTrustContext) -> Result<(), HandlerError> {
    let note = ctx
        .ui
        .input(
            &JsString::from("Project trust note"),
            Some(&JsString::from("Optional note for this demo")),
            None,
        )
        .await?;
    let message = note.filter(|n| !n.is_empty()).map_or_else(
        || "No demo note entered".into(),
        |n| js_format!("Recorded demo note: {}", n),
    );
    ctx.ui.notify(&JsString::from(&message), Some(NotifyType::Info))?;
    Ok(())
}
