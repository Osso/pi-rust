use std::future::{Future, poll_fn};
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::edit::{EditOperations, EditTool, EditToolOptions, create_edit_tool_definition};
use pi_coding_agent::core::tools::file_mutation_queue::with_file_mutation_queue;
use pi_coding_agent::core::tools::grep::GrepTool;
use pi_coding_agent::core::tools::read::ReadTool;
use pi_coding_agent::core::tools::write::WriteTool;
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};

fn execute(tool: &dyn AgentTool, params: JsValue) -> Result<AgentToolResult, JsString> {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(tool.execute("call".into(), params, None, Arc::new(|_result| Ok(())), None))
        .map_err(|error| error.message)
}

fn text(result: &AgentToolResult) -> JsString {
    let parts = result
        .content
        .iter()
        .filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(text.text.clone()),
            TextOrImageContent::Image(_) => None,
        })
        .collect::<Vec<_>>();
    JsString::join(&parts, "\n")
}

#[derive(Debug, PartialEq, Eq)]
enum EditIo {
    Access(JsString),
    Read(JsString),
    Write(JsString, JsString),
}

#[derive(Default)]
struct RecordedEditIo(Mutex<Vec<EditIo>>);

impl EditOperations for RecordedEditIo {
    fn access<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async {
            self.0.lock().unwrap().push(EditIo::Access(path.clone()));
            Ok(())
        })
    }

    fn read_file<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async {
            self.0.lock().unwrap().push(EditIo::Read(path.clone()));
            Ok(b"before\xff\r\nkeep\r\n".to_vec())
        })
    }

    fn write_file<'a>(&'a self, path: &'a JsString, content: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async {
            self.0
                .lock()
                .unwrap()
                .push(EditIo::Write(path.clone(), content.clone()));
            Ok(())
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditPhase {
    Access,
    Read,
    Write,
}

struct BlockedEditFailure {
    phase: EditPhase,
    entered: tokio::sync::Notify,
    finish: tokio::sync::Notify,
    abort: AbortController,
}

impl BlockedEditFailure {
    async fn fail_at<T>(&self, phase: EditPhase, ok: T) -> io::Result<T> {
        if phase != self.phase {
            return Ok(ok);
        }
        self.entered.notify_one();
        self.finish.notified().await;
        self.abort.abort(None);
        Err(io::Error::other(match phase {
            EditPhase::Access => "access failed",
            EditPhase::Read => "read failed",
            EditPhase::Write => "write failed",
        }))
    }
}

impl EditOperations for BlockedEditFailure {
    fn access<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(self.fail_at(EditPhase::Access, ()))
    }

    fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(self.fail_at(EditPhase::Read, b"before".to_vec()))
    }

    fn write_file<'a>(&'a self, _: &'a JsString, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(self.fail_at(EditPhase::Write, ()))
    }
}

struct UnknownAccessError;

impl EditOperations for UnknownAccessError {
    fn read_file<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        Box::pin(async { Ok(b"hello\n".to_vec()) })
    }

    fn write_file<'a>(
        &'a self,
        _absolute_path: &'a JsString,
        _content: &'a JsString,
    ) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn access<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async { Err(std::io::Error::other("disk offline")) })
    }
}

#[path = "edit_write_tools/part_1.rs"]
mod part_1;

#[path = "edit_write_tools/part_2.rs"]
mod part_2;
