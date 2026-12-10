//! Self-update planning, release lookup, notes and execution.

use super::*;

/// `SelfUpdatePlan`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfUpdatePlan {
    pub package_name: JsString,
    pub install_spec: JsString,
    pub version: JsString,
    pub should_run: bool,
    pub note: Option<JsString>,
}

/// Decision half of `getSelfUpdatePlan`; the second value is the
/// "already up to date" line printed when no update runs.
pub fn self_update_plan(
    force: bool,
    release: &LatestPiRelease,
    current_version: &JsString,
) -> (SelfUpdatePlan, Option<JsString>) {
    let package_name = release
        .package_name
        .clone()
        .unwrap_or_else(|| config::package_config().package_name.clone());
    let install_spec = pi_js_compat::js_format!("{}@{}", package_name, release.version);
    if force
        || package_name != config::package_config().package_name
        || is_newer_package_version(&release.version, current_version)
    {
        return (
            SelfUpdatePlan {
                package_name,
                install_spec,
                version: release.version.clone(),
                should_run: true,
                note: release.note.clone(),
            },
            None,
        );
    }
    let chalk = Chalk::stdout();
    (
        SelfUpdatePlan {
            package_name,
            install_spec,
            version: release.version.clone(),
            should_run: false,
            note: None,
        },
        Some(chalk.green(&pi_js_compat::js_format!(
            "{} is already up to date (v{})",
            config::package_config().app_name,
            current_version
        ))),
    )
}

/// `getSelfUpdatePlan` including the release lookup and its error mapping.
pub async fn get_self_update_plan(
    fetch: &dyn pi_ai::request::Fetch,
    current_version: &JsString,
    force: bool,
) -> Result<(SelfUpdatePlan, Option<JsString>), JsString> {
    let release = fetch_latest_release(fetch, current_version)
        .await
        .map_err(|error| error.message)?;
    Ok(self_update_plan(force, &release, current_version))
}

pub(super) async fn fetch_latest_release(
    fetch: &dyn pi_ai::request::Fetch,
    current_version: &JsString,
) -> Result<LatestPiRelease, CallbackError> {
    match get_latest_pi_release(fetch, current_version, &LatestPiReleaseOptions::default()).await {
        Ok(Some(release)) => Ok(release),
        Ok(None) => Err(CallbackError::new(pi_js_compat::js_format!(
            "Could not determine latest {} version.",
            config::package_config().app_name
        ))),
        Err(error) => {
            let message = error.error_or_string_message()?;
            Err(CallbackError::new(pi_js_compat::js_format!(
                "Could not determine latest {} version: {}",
                config::package_config().app_name,
                message
            )))
        }
    }
}

/// `printSelfUpdateUnavailable` stderr lines.
pub fn self_update_unavailable_lines(
    context: &config::InstallContext,
    npm_command: Option<&[JsString]>,
    target: &config::SelfUpdatePackageTarget,
    entrypoint: Option<&JsString>,
) -> Result<Vec<JsString>, JsString> {
    let package_name = config::package_config().package_name.clone();
    let mut lines = vec![
        pi_js_compat::js_format!(
            "error: {} cannot self-update this installation.",
            config::package_config().app_name
        ),
        config::get_self_update_unavailable_instruction(context, &package_name, npm_command, Some(target))
            .map_err(|error| error.message().clone())?,
    ];
    if let Some(entrypoint) = entrypoint {
        lines.push(JsString::default());
        lines.push(pi_js_compat::js_format!("Location of pi executable: {}", entrypoint));
    }
    Ok(lines)
}

/// `printSelfUpdateFallback` stderr line.
pub fn self_update_fallback_line(command: &config::SelfUpdateCommand) -> JsString {
    Chalk::stdout().dim(&pi_js_compat::js_format!(
        "If this keeps failing, run this command yourself: {}",
        command.display
    ))
}

/// `printPnpmSelfUpdateMetadataHint` stderr lines.
pub fn pnpm_self_update_metadata_hint_lines() -> Vec<JsString> {
    let chalk = Chalk::stdout();
    vec![
        chalk.yellow("If pnpm reports missing package versions, its cached registry metadata may be stale."),
        chalk.yellow(&pi_js_compat::js_format!(
            "Run `pnpm store prune` and retry `{} update --self`.",
            config::package_config().app_name
        )),
    ]
}

/// `printSelfUpdateNote` stdout lines, including the surrounding blank lines.
pub fn self_update_note_lines(note: &JsString, columns: Option<usize>) -> Vec<JsString> {
    let trimmed_note = note.trim();
    if trimmed_note.is_empty() {
        return Vec::new();
    }
    let width = columns.unwrap_or(80).max(20);
    let chalk = Chalk::stdout();
    let mut lines = vec![JsString::default(), chalk.bold(chalk.yellow("Update note"))];
    let mut markdown = pi_tui::Markdown::new(
        trimmed_note,
        0,
        0,
        Box::new(SelfUpdateNoteMarkdownTheme),
        None,
        pi_tui::MarkdownOptions::default(),
    );
    let rendered: Vec<JsString> = pi_tui::Component::render(&mut markdown, width)
        .into_iter()
        .map(|line| line.trim_end())
        .collect();
    lines.extend(rendered);
    lines.push(JsString::default());
    lines
}

/// `SELF_UPDATE_NOTE_MARKDOWN_THEME`.
struct SelfUpdateNoteMarkdownTheme;

impl pi_tui::MarkdownTheme for SelfUpdateNoteMarkdownTheme {
    fn heading(&self, text: &JsString) -> JsString {
        let chalk = Chalk::stdout();
        chalk.bold(chalk.yellow(text))
    }

    fn link(&self, text: &JsString) -> JsString {
        Chalk::stdout().cyan(text)
    }

    fn link_url(&self, text: &JsString) -> JsString {
        Chalk::stdout().dim(text)
    }

    fn code(&self, text: &JsString) -> JsString {
        Chalk::stdout().yellow(text)
    }

    fn code_block(&self, text: &JsString) -> JsString {
        Chalk::stdout().dim(text)
    }

    fn code_block_border(&self, text: &JsString) -> JsString {
        Chalk::stdout().dim(text)
    }

    fn quote(&self, text: &JsString) -> JsString {
        Chalk::stdout().dim(text)
    }

    fn quote_border(&self, text: &JsString) -> JsString {
        Chalk::stdout().dim(text)
    }

    fn hr(&self, text: &JsString) -> JsString {
        Chalk::stdout().dim(text)
    }

    fn list_bullet(&self, text: &JsString) -> JsString {
        Chalk::stdout().yellow(text)
    }

    fn bold(&self, text: &JsString) -> JsString {
        Chalk::stdout().bold(text)
    }

    fn italic(&self, text: &JsString) -> JsString {
        Chalk::stdout().italic(text)
    }

    fn strikethrough(&self, text: &JsString) -> JsString {
        Chalk::stdout().strikethrough(text)
    }

    fn underline(&self, text: &JsString) -> JsString {
        Chalk::stdout().underline(text)
    }
}

/// `runSelfUpdate`: one inherited-stdio child per step, in order.
pub async fn run_self_update(command: &config::SelfUpdateCommand) -> Result<(), JsString> {
    for step in self_update_steps(command) {
        let status = run_inherited_stdio_step(&step).await?;
        if !status.success() {
            return Err(self_update_step_failure(&step, status));
        }
    }
    Ok(())
}

/// The command's explicit steps, or the command itself as the only step.
fn self_update_steps(command: &config::SelfUpdateCommand) -> Vec<config::SelfUpdateCommandStep> {
    command.steps.clone().unwrap_or_else(|| {
        vec![config::SelfUpdateCommandStep {
            command: command.command.clone(),
            args: command.args.clone(),
            display: command.display.clone(),
        }]
    })
}

async fn run_inherited_stdio_step(step: &config::SelfUpdateCommandStep) -> Result<std::process::ExitStatus, JsString> {
    tokio::process::Command::from(pi_js_compat::node_child_process::node_command(
        pi_js_compat::js_json::encode_node_utf8(&step.command),
    ))
    .args(step.args.iter().map(pi_js_compat::js_json::encode_node_utf8))
    .stdin(std::process::Stdio::inherit())
    .stdout(std::process::Stdio::inherit())
    .stderr(std::process::Stdio::inherit())
    .status()
    .await
    .map_err(|error| crate::utils::child_process::node_spawn_error_message("spawn", &step.command, &error))
}

fn self_update_step_failure(step: &config::SelfUpdateCommandStep, status: std::process::ExitStatus) -> JsString {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return pi_js_compat::js_format!(
                "{} terminated by signal {}",
                step.display,
                crate::utils::child_process::signal_name(signal)
            );
        }
    }
    pi_js_compat::js_format!(
        "{} exited with code {}",
        step.display,
        status
            .code()
            .map_or_else(|| JsString::from("unknown"), |code| code.to_string().into())
    )
}
