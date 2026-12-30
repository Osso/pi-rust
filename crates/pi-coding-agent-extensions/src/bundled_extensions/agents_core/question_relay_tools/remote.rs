//! Questions from remote workers use the same parent-request relay as `contact_parent`.
use super::*;
use crate::core::session_control_db::{enqueue_remote_question, list_open_questions, remote_question_started};

pub(super) async fn send_questions(
    parent: &RemoteAgentRef<'_>,
    request_id: &JsString,
    params: &AskQuestionsParams,
    ctx: &ExtensionContext,
) -> Result<Inbox, HandlerError> {
    let session_id = ctx.session_manager()?.get_session_id();
    let db = question_control_db(ctx)?;
    let question = open_question(&parent.agent.into(), request_id, params);
    let store_ref = RuntimeMailboxStoreRef {
        session_path: remote_question_store(&session_id),
        message_id: question.question_id.clone(),
    };
    let answer_id = remote_question_answer_id(&question.question_id, params.blocking);
    if !remote_question_started(&db, &store_ref, &answer_id).map_err(handler)? {
        check_parent_version(parent, ctx).await?;
        let input = super::super::mailbox_runtime::remote_parent_contact::parent_request(
            &parent_request(&question),
            parent,
            session_id.clone(),
            store_ref,
        );
        queue_request(&db, question, &params.questions, input)?;
    }
    Ok(Inbox {
        db,
        recipient: RuntimeMailboxAddress {
            agent_id: None,
            session_id,
        },
        answer_id,
    })
}

fn queue_request(
    db: &JsString,
    question: OpenQuestion,
    questions: &[Question],
    mut input: EnqueueStoredRuntimeMailboxMessageInput,
) -> Result<(), HandlerError> {
    input.message["remoteQuestion"] = raw_json!({"requestId":question.request_id, "blocking":question.blocking});
    let texts: Vec<_> = questions.iter().map(|question| &question.question).collect();
    let body = js_json::stringify_lossless(&js_json::to_value(&texts).map_err(handler)?).into();
    enqueue_remote_question(db, &OpenQuestion { body, ..question }, &input).map_err(|error| {
        HandlerError::new(js_format!(
            "Could not queue questions for relay to parent: {}",
            error.message()
        ))
    })
}

async fn check_parent_version(parent: &RemoteAgentRef<'_>, ctx: &ExtensionContext) -> Result<(), HandlerError> {
    let rpc = ctx
        .hub_worker_rpc()?
        .ok_or_else(|| handler("Host relay is unavailable for remote child questions"))?;
    let payload = raw_json!({"toHost":parent.host, "recipientSessionId":parent.session, "remoteChildQuestions":true});
    let checked = rpc
        .request("hub_check_mailbox_session", payload)
        .await
        .map_err(|error| {
            HandlerError::new(js_format!(
                "Could not check question relay to parent on {}: {}",
                parent.host,
                error
            ))
        })?;
    if checked.as_bool() != Some(true) {
        return Err(HandlerError::new(js_format!(
            "Question relay to parent on {} is unsupported. Update both Pi daemons and workers.",
            parent.host
        )));
    }
    Ok(())
}

pub(super) fn manage(
    parent: &RemoteAgentRef<'_>,
    params: &Value,
    ctx: &ExtensionContext,
) -> Result<AgentToolResult, HandlerError> {
    match params["action"].as_string() {
        Some(action) if action == "withdraw" => {
            return Err(handler(
                "Cannot withdraw a question sent to a remote parent. The parent can still answer it.",
            ));
        }
        Some(action) if action == "list" => {}
        _ => return Err(handler("Expected manage_questions action 'list' or 'withdraw'")),
    }
    let db = question_control_db(ctx)?;
    let store = remote_question_store(&ctx.session_manager()?.get_session_id());
    let requests = list_open_questions(db, &store, &parent.agent.into()).map_err(handler)?;
    let open = requests
        .into_iter()
        .filter(|question| !question.blocking)
        .map(|question| {
            let texts =
                js_json::parse_lossless(&question.body).map_err(|error| HandlerError::new(error.into_message()))?;
            Ok(ask_questions::OpenQuestionRequest {
                request_id: question.request_id,
                questions: js_json::from_value(&texts).map_err(handler)?,
            })
        })
        .collect::<Result<Vec<_>, HandlerError>>()?;
    Ok(ask_questions::list_open_questions_result(open))
}

fn question_control_db(ctx: &ExtensionContext) -> Result<JsString, HandlerError> {
    ctx.control_db_path()?
        .ok_or_else(|| handler("Remote child questions require a control database"))
}
