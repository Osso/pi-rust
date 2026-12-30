//! Summary requests, response handling and compaction summary generation.

use super::user_messages::format_user_messages;
use super::utils::CONSTRAINT_SOURCE_RULE;
use super::*;

const SUMMARIZATION_PROMPT: &str = "The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.

Use this EXACT format:

## Goal
[What is the user trying to accomplish? Can be multiple items if the session covers different tasks.]

## Constraints & Preferences
- [What the user or an instruction file such as AGENTS.md requires, with its source: the user's words in quotes and the date if known, or the file]
- [Or \"(none)\" if none were mentioned]

## Progress
### Done
- [x] [Completed tasks/changes]

### In Progress
- [ ] [Current work]

### Blocked
- [Issues preventing progress, if any]

## Key Decisions
- **[Decision]**: [Brief rationale]

## Next Steps
1. [Ordered list of what should happen next]

## Critical Context
- [Any data, examples, or references needed to continue]
- [Or \"(none)\" if not applicable]

Keep each section concise. Preserve exact file paths, function names, and error messages.";

const UPDATE_SUMMARIZATION_PROMPT: &str = "The messages above are NEW conversation messages to incorporate into the existing summary provided in <previous-summary> tags.

Update the existing structured summary with new information. RULES:
- Retain still-current goals, sourced constraints, decisions, and context from the previous summary
- Add new progress, decisions, and context from the new messages
- Move completed work from \"In Progress\" to \"Done\"
- Remove resolved blockers and superseded state unless needed to explain the current state
- Update \"Next Steps\" based on what remains

Use this EXACT format:

## Goal
[Retain current goals and add new ones if the task expanded]

## Constraints & Preferences
- [Current and new requirements of the user or an instruction file, each with its source: the user's words in quotes and the date if known, or the file]

## Progress
### Done
- [x] [Previously and newly completed items]

### In Progress
- [ ] [Current work only]

### Blocked
- [Current blockers only]

## Key Decisions
- **[Decision]**: [Brief rationale for each still-relevant decision]

## Next Steps
1. [Update based on current state]

## Critical Context
- [Retain context still needed to continue]

Keep each section concise. Preserve exact file paths, function names, and error messages.";

const CACHED_SUMMARIZATION_PROMPT: &str = "This is an automatic request from the Pi runtime, not from the user. Write a context checkpoint summary of the conversation above. The runtime stores it and the work continues from it, so describe the work as ongoing. Do not record this request in the summary: it is not a user request, decision or restriction.

Reply with the summary text only. In this reply, do not call tools and do not answer or act on the conversation.

If the conversation starts with an earlier summary, update it: keep what is still current and drop what is superseded. The most recent messages stay in the context after your summary, so cover them only as the current state.

A tool call at the end of the conversation with the result `No result provided` is still running. Its real result follows your summary: do not report the call as failed or without a result, and do not ask to repeat it.";

const COMPACTION_MATERIALIZATION_PROMPT: &str = "Write the complete plaintext continuation summary represented by the preceding compaction checkpoint.

Return only the summary text. Preserve all context needed to continue the work, including goals, constraints with their source (the words of the user or an instruction file), completed progress, in-progress work, decisions, next steps, and critical file or error details.

Do not mention this request, encryption, or provider-native storage.";

const TURN_PREFIX_SUMMARIZATION_PROMPT: &str =
    "This is the PREFIX of a turn that was too large to keep. The SUFFIX (recent work) is retained.

Summarize the prefix to provide context for the retained suffix:

## Original Request
[What did the user ask for in this turn?]

## Early Progress
- [Key decisions and work done in the prefix]

## Context for Suffix
- [Information needed to understand the retained recent work]

Be concise. Focus on what's needed to understand the kept suffix.";

fn create_summarization_options(
    max_tokens: f64,
    api_key: Option<JsString>,
    headers: Option<ProviderHeaders>,
    env: Option<pi_ai::types::ProviderEnv>,
    signal: Option<AbortSignal>,
    session_id: Option<JsString>,
) -> SimpleStreamOptions {
    SimpleStreamOptions {
        stream: StreamOptions {
            request: ProviderRequestOptions {
                signal,
                api_key,
                headers,
                env,
                ..ProviderRequestOptions::default()
            },
            session_id,
            max_tokens: Some(max_tokens),
            cache_retention: Some(CacheRetention::None),
            ..StreamOptions::default()
        },
        ..SimpleStreamOptions::default()
    }
}

/// One summary request (`streamFn(...).result()` or `completeSimple`); acquisition and result
/// rejection escape unchanged.
pub(crate) async fn complete_summary_once(
    model: Model,
    context: Context,
    options: SimpleStreamOptions,
    stream_fn: Option<StreamFn>,
) -> Result<AssistantMessage, pi_agent_core::AgentError> {
    let result = match stream_fn {
        Some(stream_fn) => stream_fn(model, context, options)
            .await?
            .result()
            .await
            .map_err(|error| pi_ai::request::CallbackError::new(error.message().clone())),
        None => complete_simple(model, context, options).await,
    };
    result.map_err(pi_agent_core::AgentError::from)
}

/// A compaction summary request with retries for transient failures.
pub(crate) async fn complete_summarization(
    model: &Model,
    context: Context,
    mut options: SimpleStreamOptions,
    stream_fn: Option<&StreamFn>,
    retry_until_ms: Option<f64>,
) -> Result<AssistantMessage, pi_agent_core::AgentError> {
    if retry_until_ms.is_some() {
        // Proactive summaries keep every request inside their own cache window.
        options.stream.request.max_retries = Some(0.0);
    }
    let signal = options.stream.request.signal.clone();
    let stream_fn = stream_fn.cloned();
    let model = model.clone();
    crate::core::compaction::summarization_retry::retry_transient_summarization(
        move || complete_summary_once(model.clone(), context.clone(), options.clone(), stream_fn.clone()),
        signal.as_ref(),
        retry_until_ms,
    )
    .await
}

/// Options for generating or updating a conversation summary.
pub struct GenerateSummaryOptions<'a> {
    pub current_messages: &'a [AgentMessage],
    pub model: &'a Model,
    pub reserve_tokens: f64,
    pub api_key: Option<JsString>,
    pub headers: Option<ProviderHeaders>,
    pub signal: Option<AbortSignal>,
    pub custom_instructions: Option<&'a JsString>,
    pub previous_summary: Option<&'a JsString>,
    pub thinking_level: Option<pi_agent_core::harness::types::ThinkingLevel>,
    pub stream_fn: Option<&'a StreamFn>,
    pub env: Option<pi_ai::types::ProviderEnv>,
    pub session_id: Option<JsString>,
}

/// Result of materializing a provider-native compaction checkpoint into plaintext.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaterializeCompactionSummaryResult {
    Aborted,
    Summary(JsString),
}

/// Options for [`materialize_compaction_summary`].
pub struct MaterializeCompactionSummaryOptions<'a> {
    pub reserve_tokens: f64,
    pub api_key: Option<JsString>,
    pub headers: Option<ProviderHeaders>,
    pub env: Option<pi_ai::types::ProviderEnv>,
    pub signal: Option<AbortSignal>,
    pub stream_fn: Option<&'a StreamFn>,
    pub session_id: Option<JsString>,
}

fn get_summarization_max_tokens(model: &Model, reserve_tokens: f64) -> f64 {
    let model_limit = if model.max_tokens > 0.0 {
        model.max_tokens
    } else {
        f64::INFINITY
    };
    (0.8 * reserve_tokens).floor().min(model_limit)
}

fn build_compaction_materialization_messages(
    entry: &crate::core::session_manager::CompactionEntry,
) -> Result<Vec<Message>, CompactionError> {
    let checkpoint = create_compaction_summary_message(
        &entry.summary,
        entry.tokens_before,
        &entry.timestamp,
        &MessageCompactionSummaryOptions {
            duration_ms: entry.duration_ms,
            provider_native: entry.provider_native.as_deref().cloned(),
            ..MessageCompactionSummaryOptions::default()
        },
    );
    let request = AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(
            COMPACTION_MATERIALIZATION_PROMPT,
        ))]),
        input_source: None,
        provider_native: None,
        timestamp: pi_js_compat::date::js_now_millis(),
    });
    convert_to_llm(&[checkpoint, request]).map_err(|error| CompactionError::new(error.message()))
}

fn read_compaction_materialization_response(
    response: &AssistantMessage,
) -> Result<MaterializeCompactionSummaryResult, CompactionError> {
    if response.stop_reason == StopReason::Aborted {
        return Ok(MaterializeCompactionSummaryResult::Aborted);
    }
    if matches!(response.stop_reason, StopReason::Error | StopReason::Length) {
        return Err(CompactionError::new(
            JsString::from("Compaction summary materialization failed: ") + summarization_failure_reason(response),
        ));
    }
    let summary = JsString::join(
        response
            .content
            .iter()
            .filter_map(|content| match content {
                pi_ai::types::AssistantContent::Text(text) => Some(&text.text),
                _ => None,
            })
            .filter(|text| !text.trim().is_empty()),
        "\n",
    );
    if summary.is_empty() {
        return Err(CompactionError::new(
            "Compaction summary materialization returned no text",
        ));
    }
    Ok(MaterializeCompactionSummaryResult::Summary(summary))
}

/// Materialize a provider-native compaction checkpoint without mutating session state.
pub async fn materialize_compaction_summary(
    entry: &crate::core::session_manager::CompactionEntry,
    model: &Model,
    options: &MaterializeCompactionSummaryOptions<'_>,
) -> Result<MaterializeCompactionSummaryResult, CompactionError> {
    if entry.provider_native.is_none() {
        return Err(CompactionError::new(pi_js_compat::js_format!(
            "Compaction entry {} has no provider-native checkpoint",
            &entry.id
        )));
    }
    let response = complete_summarization(
        model,
        Context {
            system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.into()),
            messages: build_compaction_materialization_messages(entry)?,
            tools: None,
        },
        create_summarization_options(
            get_summarization_max_tokens(model, options.reserve_tokens),
            options.api_key.clone(),
            options.headers.clone(),
            options.env.clone(),
            options.signal.clone(),
            options.session_id.clone(),
        ),
        options.stream_fn,
        None,
    )
    .await
    .map_err(|error| CompactionError::new(error.message()))?;
    if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
        return Ok(MaterializeCompactionSummaryResult::Aborted);
    }
    read_compaction_materialization_response(&response)
}

const CONTINUATION_SUMMARIZATION_GUIDANCE: &str = "Continuation rules:
- Deduplicate repeated or semantically equivalent content. Represent each fact, message, and tool result once.
- Derive ongoing work from the actual conversation, including research and discussion; do not invent a fixed session purpose.
- Preserve pending user questions and requests, user decisions and corrections, relevant context, and unfinished work.
- Record that the user stopped, held or restricted the work only when a user message says so, and quote its words. Requests to write a summary or checkpoint come from the runtime. Drop any stop, hold or restriction in an earlier summary that came from such a request or that has no user message or quoted user words behind it.
- Distinguish completed historical work from ongoing work; do not revive it as a current task.
- Do not infer the current task or authority from the working directory or messages addressed to another session.
- Represent ambiguity or missing intent explicitly rather than inventing a goal, assignment, or authorization.
- Preserve user-stated goals and constraints, reasons for decisions, current status, unresolved blockers, next steps, and exact artifacts needed to continue.
- Prefer the latest confirmed state over superseded state. Record unresolved contradictions explicitly.
- The runtime adds the user's typed messages (`<user-messages>`) and the file lists after your summary. Do not copy these blocks; state which requirements in them still apply and which a later message replaced.
- Do not invent completion, evidence, file changes, commands, test results, or deployment state.
- Prioritize the current task, then parked tasks, then only earlier history needed to continue.";

fn build_compaction_instructions(base_prompt: &str, custom_instructions: Option<&JsString>) -> JsString {
    let mut instructions =
        JsString::from(base_prompt) + "\n\n" + CONTINUATION_SUMMARIZATION_GUIDANCE + "\n- " + CONSTRAINT_SOURCE_RULE;
    if let Some(focus) = custom_instructions
        .map(JsString::trim)
        .filter(|focus| !focus.is_empty())
    {
        instructions = instructions + "\n\nAdditional compaction focus requested by the user:\n" + focus;
    }
    instructions
}

fn summary_budget_instruction(max_tokens: f64, shorter: bool) -> String {
    let (style, fraction) = if shorter { ("shorter", 0.25) } else { ("concise", 0.5) };
    let target = (max_tokens * fraction).floor().max(1.0);
    format!(
        "Write a {style} summary of at most {target} tokens. Compress old details to preserve current facts and unresolved work."
    )
}

fn build_summary_prompt(
    options: &GenerateSummaryOptions<'_>,
    max_tokens: f64,
    shorter: bool,
) -> Result<JsString, CompactionError> {
    let budget = summary_budget_instruction(max_tokens, shorter);
    let previous_summary = options.previous_summary.filter(|summary| !summary.is_empty());
    let summary_prompt = if previous_summary.is_some() {
        UPDATE_SUMMARIZATION_PROMPT
    } else {
        SUMMARIZATION_PROMPT
    };
    let focused_prompt = build_compaction_instructions(summary_prompt, options.custom_instructions);
    let conversation_text = serialize_conversation(
        &convert_to_llm(options.current_messages).map_err(|error| CompactionError::new(error.message()))?,
    );
    let previous_summary_text = match previous_summary {
        Some(summary) => JsString::from("<previous-summary>\n") + summary + "\n</previous-summary>\n\n",
        None => JsString::default(),
    };
    Ok(JsString::from("<conversation>\n")
        + conversation_text
        + "\n</conversation>\n\n"
        + previous_summary_text
        + budget.as_str()
        + "\n\n"
        + focused_prompt)
}

fn build_summary_request(
    options: &GenerateSummaryOptions<'_>,
    shorter: bool,
) -> Result<(Context, SimpleStreamOptions), CompactionError> {
    let max_tokens = get_summarization_max_tokens(options.model, options.reserve_tokens);
    let message = Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(build_summary_prompt(
            options, max_tokens, shorter,
        )?))]),
        input_source: None,
        provider_native: None,
        timestamp: pi_js_compat::date::js_now_millis(),
    });
    let context = Context {
        system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.into()),
        messages: vec![message],
        tools: None,
    };
    Ok((
        context,
        create_summarization_options(
            max_tokens,
            options.api_key.clone(),
            options.headers.clone(),
            options.env.clone(),
            options.signal.clone(),
            options.session_id.clone(),
        ),
    ))
}

fn read_summarization_text(
    response: &AssistantMessage,
    failure_prefix: &str,
    empty_response_message: &str,
) -> Result<JsString, CompactionError> {
    if matches!(response.stop_reason, StopReason::Error | StopReason::Length) {
        return Err(CompactionError::new(
            JsString::from(failure_prefix) + ": " + summarization_failure_reason(response),
        ));
    }
    let summary = JsString::join(
        response.content.iter().filter_map(|content| match content {
            AssistantContent::Text(content) if !content.text.trim().is_empty() => Some(&content.text),
            _ => None,
        }),
        "\n",
    );
    if summary.is_empty() {
        return Err(CompactionError::new(empty_response_message));
    }
    Ok(summary)
}

async fn request_summary(
    options: &GenerateSummaryOptions<'_>,
    shorter: bool,
) -> Result<AssistantMessage, CompactionError> {
    let (context, completion_options) = build_summary_request(options, shorter)?;
    complete_summarization(options.model, context, completion_options, options.stream_fn, None)
        .await
        .map_err(|error| CompactionError::new(error.message()))
}

/// Generate a summary of the conversation using the LLM.
pub async fn generate_summary(options: &GenerateSummaryOptions<'_>) -> Result<JsString, CompactionError> {
    let mut response = request_summary(options, false).await?;
    if response.stop_reason == StopReason::Length && !options.signal.as_ref().is_some_and(AbortSignal::aborted) {
        response = request_summary(options, true).await?;
    }
    read_summarization_text(
        &response,
        "Summarization failed",
        "Compaction summarization returned no text",
    )
}

/// The request the next turn would send. Its prefix is in the provider's cache until `expires_at_ms`.
#[derive(Clone)]
pub struct CachedSummaryRequest {
    pub context: Context,
    pub options: SimpleStreamOptions,
    pub expires_at_ms: f64,
}

/// Appends only the instruction: a change to the system prompt, tools, thinking or tool choice would miss the cache.
fn append_summary_instruction(
    cached: &CachedSummaryRequest,
    max_tokens: f64,
    custom_instructions: Option<&JsString>,
    shorter: bool,
) -> Context {
    let text = JsString::from(CACHED_SUMMARIZATION_PROMPT)
        + "\n\n"
        + summary_budget_instruction(max_tokens, shorter).as_str()
        + "\n\n"
        + build_compaction_instructions(SUMMARIZATION_PROMPT, custom_instructions);
    let mut context = cached.context.clone();
    context.messages.push(Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(text))]),
        input_source: None,
        provider_native: None,
        timestamp: pi_js_compat::date::js_now_millis(),
    }));
    context
}

/// One summary of the whole context. The reply is only read, so a tool call in it never runs.
async fn generate_cached_summary(
    cached: &CachedSummaryRequest,
    reserve_tokens: f64,
    options: &CompactionSummaryOptions<'_>,
) -> Result<JsString, CompactionError> {
    let max_tokens = get_summarization_max_tokens(options.model, reserve_tokens);
    let request = |shorter| {
        let mut stream_options = cached.options.clone();
        stream_options.stream.request.signal = options.signal.clone();
        complete_summarization(
            options.model,
            append_summary_instruction(cached, max_tokens, options.custom_instructions, shorter),
            stream_options,
            options.stream_fn,
            Some(cached.expires_at_ms),
        )
    };
    let mut response = request(false)
        .await
        .map_err(|error| CompactionError::new(error.message()))?;
    if response.stop_reason == StopReason::Length
        && !options.signal.as_ref().is_some_and(AbortSignal::aborted)
        && pi_js_compat::date::js_now_millis() < cached.expires_at_ms
    {
        response = request(true)
            .await
            .map_err(|error| CompactionError::new(error.message()))?;
    }
    if response.stop_reason == StopReason::ToolUse {
        return Err(CompactionError::new(
            "Summarization failed: the model called a tool instead of writing the summary",
        ));
    }
    read_summarization_text(
        &response,
        "Summarization failed",
        "Compaction summarization returned no text",
    )
}

/// Options shared by the summary calls inside [`compact`].
pub struct CompactionSummaryOptions<'a> {
    pub model: &'a Model,
    pub api_key: Option<JsString>,
    pub headers: Option<ProviderHeaders>,
    pub custom_instructions: Option<&'a JsString>,
    pub signal: Option<AbortSignal>,
    pub thinking_level: Option<pi_agent_core::harness::types::ThinkingLevel>,
    pub stream_fn: Option<&'a StreamFn>,
    pub env: Option<pi_ai::types::ProviderEnv>,
    pub session_id: Option<JsString>,
    /// Continue the cached conversation instead of sending it as text.
    pub cached: Option<CachedSummaryRequest>,
}

fn build_history_summary_options<'a>(
    preparation: &'a CompactionPreparation,
    options: &'a CompactionSummaryOptions<'a>,
) -> GenerateSummaryOptions<'a> {
    GenerateSummaryOptions {
        current_messages: &preparation.messages_to_summarize,
        model: options.model,
        reserve_tokens: preparation.settings.reserve_tokens,
        api_key: options.api_key.clone(),
        headers: options.headers.clone(),
        signal: options.signal.clone(),
        custom_instructions: options.custom_instructions,
        previous_summary: preparation.previous_summary.as_ref(),
        thinking_level: options.thinking_level,
        stream_fn: options.stream_fn,
        env: options.env.clone(),
        session_id: options.session_id.clone(),
    }
}

struct TurnPrefixSummaryRequestOptions<'a> {
    messages: &'a [AgentMessage],
    model: &'a Model,
    reserve_tokens: f64,
    api_key: Option<JsString>,
    headers: Option<ProviderHeaders>,
    env: Option<pi_ai::types::ProviderEnv>,
    signal: Option<AbortSignal>,
    custom_instructions: Option<&'a JsString>,
    session_id: Option<JsString>,
}

/// Half the reserve, capped by the model output limit when it has one.
fn turn_prefix_max_tokens(reserve_tokens: f64, model_max_tokens: f64) -> f64 {
    let model_limit = if model_max_tokens > 0.0 {
        model_max_tokens
    } else {
        f64::INFINITY
    };
    (0.5 * reserve_tokens).floor().min(model_limit)
}

fn build_turn_prefix_summary_request(
    options: &TurnPrefixSummaryRequestOptions<'_>,
) -> Result<(Context, SimpleStreamOptions), CompactionError> {
    let max_tokens = turn_prefix_max_tokens(options.reserve_tokens, options.model.max_tokens);
    let conversation_text = serialize_conversation(
        &convert_to_llm(options.messages).map_err(|error| CompactionError::new(error.message()))?,
    );
    let prompt_text = JsString::from("<conversation>\n")
        + conversation_text
        + "\n</conversation>\n\n"
        + build_compaction_instructions(TURN_PREFIX_SUMMARIZATION_PROMPT, options.custom_instructions);
    let message = Message::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Blocks(vec![TextOrImageContent::Text(TextContent::new(prompt_text))]),
        input_source: None,
        provider_native: None,
        timestamp: pi_js_compat::date::js_now_millis(),
    });
    Ok((
        Context {
            system_prompt: Some(SUMMARIZATION_SYSTEM_PROMPT.into()),
            messages: vec![message],
            tools: None,
        },
        create_summarization_options(
            max_tokens,
            options.api_key.clone(),
            options.headers.clone(),
            options.env.clone(),
            options.signal.clone(),
            options.session_id.clone(),
        ),
    ))
}

async fn generate_turn_prefix_summary(
    options: &TurnPrefixSummaryRequestOptions<'_>,
    stream_fn: Option<&StreamFn>,
) -> Result<JsString, CompactionError> {
    let (context, request_options) = build_turn_prefix_summary_request(options)?;
    let response = complete_summarization(options.model, context, request_options, stream_fn, None)
        .await
        .map_err(|error| CompactionError::new(error.message()))?;
    read_summarization_text(
        &response,
        "Turn prefix summarization failed",
        "Turn prefix summarization returned no text",
    )
}

async fn generate_split_turn_summary(
    preparation: &CompactionPreparation,
    options: &CompactionSummaryOptions<'_>,
) -> Result<JsString, CompactionError> {
    let history_text = if preparation.messages_to_summarize.is_empty() {
        preparation
            .previous_summary
            .as_ref()
            .map_or_else(|| JsString::from("No prior history."), strip_runtime_blocks)
    } else {
        generate_summary(&build_history_summary_options(preparation, options)).await?
    };

    let turn_prefix_result = generate_turn_prefix_summary(
        &TurnPrefixSummaryRequestOptions {
            messages: &preparation.turn_prefix_messages,
            model: options.model,
            reserve_tokens: preparation.settings.reserve_tokens,
            api_key: options.api_key.clone(),
            headers: options.headers.clone(),
            env: options.env.clone(),
            signal: options.signal.clone(),
            custom_instructions: options.custom_instructions,
            session_id: options.session_id.clone(),
        },
        options.stream_fn,
    )
    .await?;
    Ok(history_text + "\n\n---\n\n**Turn Context (split turn):**\n\n" + turn_prefix_result)
}

async fn generate_compaction_summary(
    preparation: &CompactionPreparation,
    options: &CompactionSummaryOptions<'_>,
) -> Result<JsString, CompactionError> {
    if let Some(cached) = &options.cached {
        return generate_cached_summary(cached, preparation.settings.reserve_tokens, options).await;
    }
    if preparation.is_split_turn && !preparation.turn_prefix_messages.is_empty() {
        return generate_split_turn_summary(preparation, options).await;
    }
    generate_summary(&build_history_summary_options(preparation, options)).await
}

/// Generate summaries for compaction using prepared data.
pub async fn compact(
    preparation: &CompactionPreparation,
    model: &Model,
    options: &CompactionSummaryOptions<'_>,
) -> Result<CompactionResult, CompactionError> {
    let started_at = now_millis();
    let summary_result = generate_compaction_summary(preparation, options).await?;
    let file_lists = compute_file_lists(&preparation.file_ops);
    let summary = summary_result
        + format_user_messages(&preparation.user_messages)
        + format_file_operations(&file_lists.read_files, &file_lists.modified_files);

    if preparation.first_kept_entry_id.is_empty() {
        return Err(CompactionError::new(
            "First kept entry has no UUID - session may need migration",
        ));
    }
    Ok(CompactionResult {
        summary,
        first_kept_entry_id: preparation.first_kept_entry_id.clone(),
        tokens_before: preparation.tokens_before,
        duration_ms: Some((now_millis() - started_at) as f64),
        estimated_tokens_after: None,
        kept_from_previous_context_tokens: None,
        compacted_result_tokens: None,
        compacted_result_bytes: None,
        source: Some(CompactionSourceInfo {
            r#type: CompactionSourceType::Local,
            provider: model.provider.clone(),
            model: model.id.clone(),
        }),
        provider_native: None,
        details: Some(compaction_details_value(file_lists, &preparation.user_messages)?),
    })
}

fn compaction_details_value(
    file_lists: FileLists,
    user_messages: &[TypedUserMessage],
) -> Result<Value, CompactionError> {
    pi_js_compat::js_json::to_value(&CompactionDetails {
        read_files: file_lists.read_files,
        modified_files: file_lists.modified_files,
        user_messages: user_messages.to_vec(),
    })
    .map_err(|failure| CompactionError::new(failure.to_string()))
}
