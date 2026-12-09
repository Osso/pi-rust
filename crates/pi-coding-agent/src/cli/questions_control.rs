//! Non-interactive access to the stored question center.

use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use pi_ai::request::CallbackError;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue, encode_node_utf8};

use crate::cli::control_command::{ControlCommandDependencies, ControlCommandOutcome};
use crate::questions::question_center::{
    AgentQuestionEntry, AgentQuestionState, QuestionCenter, QuestionEntry, SessionAddress, UserQuestionEntry,
    answer_agent_question, ask_agent, list_question_entries, open_question_center, read_question_entry,
};

const USAGE: &str = "Usage:\n  pi control questions list [--json]\n  pi control questions answer <a-ref> <answer>            answer or revise a one-question entry\n  pi control questions answer <a-ref> --json <answers>     answers object keyed by exact question text\n  pi control questions ask <session-id> [--host <host>] <question>\n  pi control questions follow-up <u-ref> <question>\n";

/// Handles `pi control questions ...`.
pub fn handle_questions_control(
    args: &[String],
    dependencies: &dyn ControlCommandDependencies,
) -> Result<ControlCommandOutcome, CallbackError> {
    let Some(action_args) = args.get(2..) else {
        return Ok(failed());
    };
    let help = super::is_help_flag(action_args.first()) || super::is_help_flag(action_args.get(1));
    if action_args.is_empty() || help {
        let to_stdout = !action_args.is_empty();
        write_text(dependencies, to_stdout, USAGE);
        return Ok(ControlCommandOutcome {
            handled: true,
            exit_code: Some(if to_stdout { 0 } else { 1 }),
        });
    }

    match run_questions_command(action_args, dependencies) {
        Ok(()) => Ok(ControlCommandOutcome {
            handled: true,
            exit_code: None,
        }),
        Err(error) => {
            let message = error.error_or_string_message()?;
            dependencies.stderr(&encode_node_utf8(&js_format!("{}\n", message)));
            Ok(failed())
        }
    }
}

fn run_questions_command(args: &[String], dependencies: &dyn ControlCommandDependencies) -> Result<(), CallbackError> {
    let center = open_question_center_for_cli(dependencies)?;
    run_question_action(&center, args, dependencies)
}

fn run_question_action(
    center: &QuestionCenter,
    args: &[String],
    dependencies: &dyn ControlCommandDependencies,
) -> Result<(), CallbackError> {
    match args.first().map(String::as_str) {
        Some("list") => list_questions(center, &args[1..], dependencies),
        Some("answer") => answer_question(center, &args[1..], dependencies),
        Some("ask") => ask_question(center, &args[1..], dependencies),
        Some("follow-up") => follow_up(center, &args[1..], dependencies),
        _ => Err(CallbackError::new(USAGE)),
    }
}

fn open_question_center_for_cli(
    dependencies: &dyn ControlCommandDependencies,
) -> Result<QuestionCenter, CallbackError> {
    let cwd = crate::utils::paths::process_cwd().map_err(CallbackError::from)?;
    let agent_dir = crate::config::get_agent_dir().map_err(CallbackError::from)?;
    let settings = SettingsManager::create(
        &cwd,
        Some(&agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(CallbackError::from)?;
    let control_db_path = dependencies.control_db_path()?;
    open_question_center(&settings, control_db_path).map_err(CallbackError::from)
}

fn list_questions(
    center: &QuestionCenter,
    args: &[String],
    dependencies: &dyn ControlCommandDependencies,
) -> Result<(), CallbackError> {
    if let Some(unknown) = args.iter().find(|arg| *arg != "--json") {
        return Err(CallbackError::new(js_format!(
            "Unknown argument for list: {}",
            unknown.as_str()
        )));
    }
    let entries = list_question_entries(center).map_err(CallbackError::from)?;
    if !args.is_empty() {
        let value = JsValue::Array(entries.iter().map(QuestionEntry::to_js_value).collect());
        dependencies.stdout(&encode_node_utf8(&js_format!(
            "{}\n",
            js_json::stringify_lossless_pretty(&value)
        )));
    } else if entries.is_empty() {
        dependencies.stdout("No stored questions.\n");
    } else {
        let lines = entries.iter().map(describe_entry).collect::<Result<Vec<_>, _>>()?;
        dependencies.stdout(&encode_node_utf8(&JsString::join(lines, "\n\n")));
        dependencies.stdout("\n");
    }
    Ok(())
}

fn answer_question(
    center: &QuestionCenter,
    args: &[String],
    dependencies: &dyn ControlCommandDependencies,
) -> Result<(), CallbackError> {
    let reference = JsString::from(args.first().map(String::as_str).unwrap_or_default());
    let entry = read_question_entry(center, &reference).map_err(CallbackError::from)?;
    let entry = match entry {
        QuestionEntry::Agent(entry) => entry,
        other => {
            return Err(CallbackError::new(js_format!(
                "{} is your question; agents answer it.",
                other.ref_id()
            )));
        }
    };
    let answers = parse_answers(&entry, &args[1..])?;
    let outcome = answer_agent_question(center, &entry, &answers, &[]).map_err(CallbackError::from)?;
    dependencies.stdout(&encode_node_utf8(&js_format!(
        "{} {}\n",
        answer_outcome(outcome),
        entry.ref_id
    )));
    Ok(())
}

fn ask_question(
    center: &QuestionCenter,
    args: &[String],
    dependencies: &dyn ControlCommandDependencies,
) -> Result<(), CallbackError> {
    let Some(session_id) = args.first().filter(|session_id| !session_id.is_empty()) else {
        return Err(CallbackError::new("Missing session ID."));
    };
    let mut words = args[1..].to_vec();
    let host = match words.iter().position(|word| word == "--host") {
        Some(index) => {
            let host = words
                .get(index + 1)
                .filter(|host| !host.is_empty())
                .cloned()
                .ok_or_else(|| CallbackError::new("Missing value for --host."))?;
            words.drain(index..index + 2);
            Some(host)
        }
        None => None,
    };
    let question = JsString::join(words.iter().map(|word| JsString::from(word.as_str())), " ");
    let entry = ask_agent(
        center,
        &SessionAddress {
            session_id: session_id.as_str().into(),
            host: host.map(JsString::from),
        },
        &question,
        None,
    )
    .map_err(CallbackError::from)?;
    dependencies.stdout(&encode_node_utf8(&js_format!("asked {}\n", entry.ref_id)));
    Ok(())
}

fn follow_up(
    center: &QuestionCenter,
    args: &[String],
    dependencies: &dyn ControlCommandDependencies,
) -> Result<(), CallbackError> {
    let reference = JsString::from(args.first().map(String::as_str).unwrap_or_default());
    let entry = read_question_entry(center, &reference).map_err(CallbackError::from)?;
    let entry = match entry {
        QuestionEntry::User(entry) => entry,
        other => {
            return Err(CallbackError::new(js_format!(
                "{} is an agent question; answer it instead.",
                other.ref_id()
            )));
        }
    };
    let question = JsString::join(args[1..].iter().map(|word| JsString::from(word.as_str())), " ");
    let followed_up = ask_agent(center, &entry.session, &question, Some(&entry)).map_err(CallbackError::from)?;
    dependencies.stdout(&encode_node_utf8(&js_format!("asked {}\n", followed_up.ref_id)));
    Ok(())
}

fn parse_answers(entry: &AgentQuestionEntry, args: &[String]) -> Result<JsObject, CallbackError> {
    if args.first().map(String::as_str) == Some("--json") {
        return parse_json_answers(args);
    }
    parse_single_question_answer(entry, args)
}

fn parse_json_answers(args: &[String]) -> Result<JsObject, CallbackError> {
    let input = args.get(1).map(String::as_str).unwrap_or_default();
    let parsed = js_json::parse_lossless(input).map_err(|error| CallbackError::new(error.to_string()))?;
    let Some(parsed) = parsed.as_object() else {
        return Err(CallbackError::new(
            "--json expects an object of answers keyed by question text.",
        ));
    };
    parsed
        .iter()
        .map(|(question, answer)| {
            let answer = js_json::to_js_string(answer).map_err(|error| CallbackError::new(error.to_owned()))?;
            Ok((question.clone(), JsValue::String(answer)))
        })
        .collect()
}

fn parse_single_question_answer(entry: &AgentQuestionEntry, args: &[String]) -> Result<JsObject, CallbackError> {
    let questions = entry
        .questions
        .as_ref()
        .and_then(JsValue::as_array)
        .ok_or_else(|| CallbackError::new(js_format!("{} asks several questions; use --json.", entry.ref_id)))?;
    if questions.len() != 1 {
        return Err(CallbackError::new(js_format!(
            "{} asks several questions; use --json.",
            entry.ref_id
        )));
    }
    let question = questions[0]
        .get("question")
        .and_then(JsValue::as_string)
        .ok_or_else(|| CallbackError::new(js_format!("{} has invalid stored question text.", entry.ref_id)))?;
    let answer = JsString::join(args.iter().map(|argument| JsString::from(argument.as_str())), " ");
    Ok(JsObject::from([(question.clone(), JsValue::String(answer))]))
}

fn describe_entry(entry: &QuestionEntry) -> Result<JsString, CallbackError> {
    let location = entry
        .session()
        .host
        .as_ref()
        .filter(|host| !host.is_empty())
        .map_or_else(
            || entry.session().session_id.clone(),
            |host| js_format!("{}:{}", host, entry.session().session_id),
        );
    let head = js_format!(
        "{} {} {} {}",
        entry.ref_id(),
        crate::questions::question_center::question_state_name(entry),
        entry.created_at(),
        location
    );
    match entry {
        QuestionEntry::User(entry) => Ok(describe_user_entry(entry, &head)),
        QuestionEntry::Agent(entry) => describe_agent_entry(entry, &head),
    }
}

fn describe_user_entry(entry: &UserQuestionEntry, head: &JsString) -> JsString {
    let parent = entry
        .parent_id
        .map(|parent_id| js_format!(" (follow-up to u{})", parent_id))
        .unwrap_or_default();
    let mut lines = vec![
        js_format!("{}{}", head, parent),
        js_format!("  you asked: {}", entry.question),
    ];
    if let Some(answer) = &entry.answer {
        lines.push("  answer source: Agent".into());
        lines.push(js_format!("  → {}", answer));
    }
    JsString::join(lines, "\n")
}

fn describe_agent_entry(entry: &AgentQuestionEntry, head: &JsString) -> Result<JsString, CallbackError> {
    let source = agent_answer_source(entry)?;
    let questions = entry
        .questions
        .as_ref()
        .and_then(JsValue::as_array)
        .ok_or_else(|| CallbackError::new(js_format!("{} has invalid stored questions.", entry.ref_id)))?;
    let mut lines = vec![js_format!("{}{}", head, source)];
    for question in questions {
        lines.push(describe_agent_answer(entry, question)?);
    }
    Ok(JsString::join(lines, "\n"))
}

fn agent_answer_source(entry: &AgentQuestionEntry) -> Result<JsString, CallbackError> {
    if entry.state != AgentQuestionState::Answered {
        return Ok(JsString::default());
    }
    let answerer = match entry.answered_by.as_ref() {
        None | Some(JsValue::Null) => JsString::from("unknown"),
        Some(value) => js_json::to_js_string(value).map_err(|error| CallbackError::new(error.to_owned()))?,
    };
    let revised = entry.revised_at.as_ref().is_some_and(pi_js_compat::js_json::is_truthy);
    Ok(js_format!(
        " by {}{}",
        answerer,
        if revised { " (revised)" } else { "" }
    ))
}

fn describe_agent_answer(entry: &AgentQuestionEntry, question: &JsValue) -> Result<JsString, CallbackError> {
    let question_text = question
        .get("question")
        .map(|value| js_json::to_js_string(value).map_err(|error| CallbackError::new(error.to_owned())))
        .transpose()?
        .unwrap_or_else(|| "undefined".into());
    let answer = entry.answers.as_ref().and_then(|answers| answers.get(&question_text));
    match answer {
        Some(answer) => Ok(js_format!(
            "  {} → {}",
            question_text,
            js_json::to_js_string(answer).map_err(|error| CallbackError::new(error.to_owned()))?
        )),
        None => Ok(js_format!("  {}", question_text)),
    }
}

fn answer_outcome(outcome: crate::questions::question_center::AnswerOutcome) -> &'static str {
    match outcome {
        crate::questions::question_center::AnswerOutcome::Answered => "answered",
        crate::questions::question_center::AnswerOutcome::Revised => "revised",
    }
}

fn write_text(dependencies: &dyn ControlCommandDependencies, to_stdout: bool, text: &str) {
    if to_stdout {
        dependencies.stdout(text);
    } else {
        dependencies.stderr(text);
    }
}

fn failed() -> ControlCommandOutcome {
    ControlCommandOutcome {
        handled: true,
        exit_code: Some(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::session_control_db::{
        PostSupervisorRequestInput, SupervisorReplyRoute, SupervisorRequestKind, claim_next_supervisor_request,
        complete_supervisor_request,
    };
    use crate::questions::question_center::{QuestionCenter, QuestionEntry, list_question_entries};
    use pi_js_compat::js_json::{JsObject, JsString, JsValue};
    use std::sync::Mutex;

    const QUESTION: &str = "Which test runner should this project use?";

    #[derive(Default)]
    struct Output {
        stdout: Mutex<String>,
        stderr: Mutex<String>,
    }

    impl ControlCommandDependencies for Output {
        fn stdout(&self, text: &str) {
            self.stdout.lock().unwrap().push_str(text);
        }

        fn stderr(&self, text: &str) {
            self.stderr.lock().unwrap().push_str(text);
        }
    }

    #[test]
    fn list_and_answer_commands_report_state_and_result() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("control.sqlite").to_string_lossy().into_owned();
        let route = SupervisorReplyRoute {
            session_id: "asker".into(),
            agent_id: None,
            request_id: "call-1".into(),
            host: Some("laptop".into()),
        };
        let route_value = js_json::to_value(&route).unwrap();
        let payload = JsObject::from([(
            "questions".into(),
            JsValue::Array(vec![JsValue::Object(JsObject::from([(
                "question".into(),
                JsValue::String(QUESTION.into()),
            )]))]),
        )]);
        let id = crate::core::session_control_db::post_supervisor_request(
            &path,
            &PostSupervisorRequestInput {
                sender_session_id: "asker".into(),
                project_id: "questions-cli-test".into(),
                kind: SupervisorRequestKind::Question,
                payload,
                reply_to: Some(route_value),
                deadline_at: "9999-12-31T23:59:59.999Z".to_owned(),
            },
        )
        .unwrap();
        let claim = claim_next_supervisor_request(&path, &"claim".into()).unwrap().unwrap();
        complete_supervisor_request(
            &path,
            id,
            &"claim".into(),
            &js_json::parse_lossless(r#"{"kind":"escalate","reason":"Tradeoff."}"#).unwrap(),
        )
        .unwrap();
        assert_eq!(claim.id, id);

        let center = QuestionCenter {
            control_db_path: path.into(),
            supervisor_session_id: Some(JsString::from("supervisor-session")),
        };
        let output = Output::default();
        run_question_action(&center, &["list".into()], &output).unwrap();
        assert!(output.stdout.lock().unwrap().contains("a1 open"));
        assert!(output.stdout.lock().unwrap().contains("laptop:asker"));

        run_question_action(&center, &["answer".into(), "a1".into(), "vitest".into()], &output).unwrap();
        assert!(output.stdout.lock().unwrap().ends_with("answered a1\n"));
        let entries = list_question_entries(&center).unwrap();
        let QuestionEntry::Agent(entry) = &entries[0] else {
            panic!("expected agent question")
        };
        let description = describe_entry(&QuestionEntry::Agent(entry.clone())).unwrap();
        assert!(description.contains("by user"));
        assert!(description.contains(format!("{QUESTION} → vitest")));
        let json_output = Output::default();
        run_question_action(&center, &["list".into(), "--json".into()], &json_output).unwrap();
        let json_entries: Vec<serde_json::Value> = serde_json::from_str(&json_output.stdout.lock().unwrap()).unwrap();
        let answered_json = json_entries
            .iter()
            .find(|entry| entry["ref"] == "a1")
            .expect("answered JSON entry");
        assert_eq!(answered_json["state"], "answered");
        assert_eq!(answered_json["answers"][QUESTION], "vitest");
        run_question_action(
            &center,
            &[
                "answer".into(),
                "a1".into(),
                "--json".into(),
                format!(r#"{{"{QUESTION}":"jest"}}"#),
            ],
            &output,
        )
        .unwrap();
        assert!(output.stdout.lock().unwrap().ends_with("revised a1\n"));

        assert_question_follow_up_delivery(&center, &output);
    }

    #[test]
    fn ask_rejects_an_empty_session_id_before_storing_the_question() {
        let directory = tempfile::tempdir().unwrap();
        let center = QuestionCenter {
            control_db_path: directory
                .path()
                .join("control.sqlite")
                .to_string_lossy()
                .into_owned()
                .into(),
            supervisor_session_id: None,
        };
        let output = Output::default();
        let error =
            run_question_action(&center, &["ask".into(), String::new(), "Status?".into()], &output).unwrap_err();
        assert_eq!(error.message, "Missing session ID.");
        assert!(output.stdout.lock().unwrap().is_empty());
        assert!(list_question_entries(&center).unwrap().is_empty());
    }

    fn assert_question_follow_up_delivery(center: &QuestionCenter, output: &Output) {
        run_question_action(
            center,
            &[
                "ask".into(),
                "worker".into(),
                "--host".into(),
                "laptop".into(),
                "Why".into(),
                "did".into(),
                "CI".into(),
                "fail?".into(),
            ],
            output,
        )
        .unwrap();
        assert!(output.stdout.lock().unwrap().ends_with("asked u1\n"));
        run_question_action(
            center,
            &["follow-up".into(), "u1".into(), "Which".into(), "package?".into()],
            output,
        )
        .unwrap();
        assert!(output.stdout.lock().unwrap().ends_with("asked u2\n"));
        let wrong_side = run_question_action(center, &["answer".into(), "u001".into(), "yes".into()], output);
        assert_eq!(
            wrong_side.unwrap_err().message,
            "u1 is your question; agents answer it."
        );
        let wrong_side = run_question_action(center, &["follow-up".into(), "a001".into(), "Why?".into()], output);
        assert_eq!(
            wrong_side.unwrap_err().message,
            "a1 is an agent question; answer it instead."
        );
        let messages = crate::core::session_control_db::list_runtime_mailbox_messages(&center.control_db_path).unwrap();
        let follow_up = messages
            .iter()
            .find(|message| message.store_ref.message_id == "user_question:2")
            .expect("follow-up mailbox message");
        assert_eq!(follow_up.recipient.session_id, "worker");
        assert!(follow_up.body.to_utf8_lossy().contains("Which package?"));
        assert!(output.stderr.lock().unwrap().is_empty());
    }

    #[test]
    fn help_is_written_to_the_expected_stream() {
        let output = Output::default();
        let outcome = handle_questions_control(&["control".into(), "questions".into()], &output).unwrap();
        assert_eq!(outcome.exit_code, Some(1));
        assert!(output.stderr.lock().unwrap().contains("pi control questions list"));
        assert!(output.stdout.lock().unwrap().is_empty());

        let outcome =
            handle_questions_control(&["control".into(), "questions".into(), "--help".into()], &output).unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert!(output.stdout.lock().unwrap().contains("pi control questions list"));

        // QA r75: `answer --help` was read as a question reference and `ask --help` as question text.
        for action in ["list", "answer", "ask", "follow-up"] {
            let output = Output::default();
            let outcome = handle_questions_control(
                &["control".into(), "questions".into(), action.into(), "-h".into()],
                &output,
            )
            .unwrap();
            assert_eq!(outcome.exit_code, Some(0), "{action}");
            assert!(output.stdout.lock().unwrap().starts_with("Usage:"), "{action}");
            assert!(output.stderr.lock().unwrap().is_empty(), "{action}");
        }
    }

    /// QA r75: `list --unknown` listed questions and `ask <id> --host` reported an empty question.
    #[test]
    fn list_rejects_unknown_arguments_and_ask_requires_a_host_value() {
        let directory = tempfile::tempdir().unwrap();
        let center = QuestionCenter {
            control_db_path: directory
                .path()
                .join("control.sqlite")
                .to_string_lossy()
                .into_owned()
                .into(),
            supervisor_session_id: None,
        };
        let output = Output::default();
        let list = run_question_action(&center, &["list".into(), "--unknown-qa".into()], &output);
        assert_eq!(list.unwrap_err().message, "Unknown argument for list: --unknown-qa");
        for host_args in [
            vec!["--host".to_owned()],
            vec!["--host".to_owned(), String::new(), "Why?".to_owned()],
        ] {
            let mut ask = vec!["ask".to_owned(), "worker".to_owned()];
            ask.extend(host_args);
            assert_eq!(
                run_question_action(&center, &ask, &output).unwrap_err().message,
                "Missing value for --host."
            );
        }
        assert!(list_question_entries(&center).unwrap().is_empty());
        assert!(output.stdout.lock().unwrap().is_empty());
    }
}
