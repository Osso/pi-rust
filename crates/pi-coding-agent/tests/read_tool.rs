use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use pi_agent_core::agent::{AgentTool, AgentToolResult};
use pi_ai::request::BoxFuture;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::tools::read::{
    ReadOperations, ReadRange, ReadStream, ReadStreamReader, ReadTool, ReadToolOptions,
};
use pi_coding_agent::core::tools::truncate::DEFAULT_MAX_BYTES;
use pi_js_compat::abort::{AbortController, AbortReason};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};
use tokio::sync::Notify;

fn execute(tool: &ReadTool, params: JsValue) -> Result<AgentToolResult, JsString> {
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(tool.execute("call".to_owned(), params, None, Arc::new(|_result| Ok(())), None))
        .map_err(|error| error.message)
}

fn text(result: &AgentToolResult) -> JsString {
    JsString::join(
        result.content.iter().filter_map(|entry| match entry {
            TextOrImageContent::Text(text) => Some(&text.text),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    )
}

struct RangeOperations {
    full_reads: AtomicUsize,
    range_reads: AtomicUsize,
}

impl ReadOperations for RangeOperations {
    fn read_file<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        self.full_reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(std::io::Error::other("full read should not be used")) })
    }

    fn read_range(&self) -> Option<ReadRange<'_>> {
        Some(Box::new(move |_absolute_path, start, end| {
            self.range_reads.fetch_add(1, Ordering::SeqCst);
            assert_eq!((start, end), (0.0, (DEFAULT_MAX_BYTES + 1) as f64));
            Box::pin(async { Ok(b"Line 1\nLine 2\nLine 3".to_vec()) })
        }))
    }

    fn stat<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Option<f64>>> {
        Box::pin(async { Ok(Some(DEFAULT_MAX_BYTES as f64 * 4.0)) })
    }

    fn access<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

struct SingleByteReader {
    bytes: std::vec::IntoIter<u8>,
    close_count: Arc<AtomicUsize>,
}

impl tokio::io::AsyncRead for SingleByteReader {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if buffer.remaining() > 0
            && let Some(byte) = self.bytes.next()
        {
            buffer.put_slice(&[byte]);
        }
        std::task::Poll::Ready(Ok(()))
    }
}

impl ReadStreamReader for SingleByteReader {
    fn close<'a>(self: Box<Self>) -> BoxFuture<'a, std::io::Result<()>>
    where
        Self: 'a,
    {
        self.close_count.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

struct StreamOperations {
    bytes: Vec<u8>,
    full_reads: AtomicUsize,
    stream_reads: AtomicUsize,
    close_count: Arc<AtomicUsize>,
}

impl ReadOperations for StreamOperations {
    fn read_file<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        self.full_reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(std::io::Error::other("full read should not be used")) })
    }

    fn create_read_stream<'a>(
        &'a self,
        _absolute_path: &'a JsString,
        _signal: Option<pi_js_compat::abort::AbortSignal>,
    ) -> Option<ReadStream<'a>> {
        let bytes = self.bytes.clone();
        let stream_reads = &self.stream_reads;
        let close_count = Arc::clone(&self.close_count);
        Some(Box::pin(async move {
            stream_reads.fetch_add(1, Ordering::SeqCst);
            let reader = SingleByteReader {
                bytes: bytes.into_iter(),
                close_count,
            };
            Ok(Box::new(reader) as Box<dyn ReadStreamReader>)
        }))
    }

    fn stat<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<Option<f64>>> {
        Box::pin(async move { Ok(Some(self.bytes.len() as f64)) })
    }

    fn access<'a>(&'a self, _absolute_path: &'a JsString) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

#[derive(Default)]
struct StatGatedRead {
    abort_during_stat: Option<AbortController>,
    stat_entered: Notify,
    release_stat: Notify,
    file_read: Notify,
}

impl ReadOperations for StatGatedRead {
    fn access<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, std::io::Result<()>> {
        Box::pin(async { Ok(()) })
    }

    fn stat<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, std::io::Result<Option<f64>>> {
        Box::pin(async move {
            if let Some(controller) = &self.abort_during_stat {
                controller.abort(Some(AbortReason::Value(json!("stop reading"))));
            }
            self.stat_entered.notify_one();
            self.release_stat.notified().await;
            Ok(None)
        })
    }

    fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, std::io::Result<Vec<u8>>> {
        Box::pin(async move {
            self.file_read.notify_one();
            Ok(b"alpha\nbeta".to_vec())
        })
    }
}

const ABORT_TEST_TIMEOUT: Duration = Duration::from_secs(5);

fn start_stat_gated_read(
    operations: Arc<StatGatedRead>,
    controller: &AbortController,
) -> BoxFuture<'static, Result<AgentToolResult, pi_agent_core::agent::ToolError>> {
    ReadTool::with_options(
        "/repo",
        ReadToolOptions {
            operations: Some(operations),
            auto_resize_images: None,
        },
    )
    .execute(
        "call".into(),
        json!({"path": "page.txt"}),
        Some(controller.signal()),
        Arc::new(|_| Ok(())),
        None,
    )
}

fn base64_png() -> Vec<u8> {
    const PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAX+XDSwAAAABJRU5ErkJggg==";
    use pi_js_compat::base64::buffer_from_base64;
    buffer_from_base64(PNG)
}

fn tiny_bmp() -> Vec<u8> {
    let mut buffer = vec![0_u8; 58];
    buffer[0..2].copy_from_slice(b"BM");
    buffer[2..6].copy_from_slice(&58_u32.to_le_bytes());
    buffer[10..14].copy_from_slice(&54_u32.to_le_bytes());
    buffer[14..18].copy_from_slice(&40_u32.to_le_bytes());
    buffer[18..22].copy_from_slice(&1_i32.to_le_bytes());
    buffer[22..26].copy_from_slice(&1_i32.to_le_bytes());
    buffer[26..28].copy_from_slice(&1_u16.to_le_bytes());
    buffer[28..30].copy_from_slice(&24_u16.to_le_bytes());
    buffer[30..34].copy_from_slice(&0_u32.to_le_bytes());
    buffer[34..38].copy_from_slice(&4_u32.to_le_bytes());
    buffer[56] = 0xff;
    buffer
}

async fn config_root_read(cwd: &str, root: &str, path: &JsString) -> Result<JsString, JsString> {
    let definition = pi_coding_agent::core::tools::read::create_agent_config_read_tool_definition(cwd, root);
    (definition.execute)("root-read".into(), json!({"path":path}), None, None, None)
        .await
        .map(|result| text(&result))
        .map_err(|error| error.message)
}

#[tokio::test]
async fn read_waits_for_a_running_write_of_the_same_file() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("plan.md");
    std::fs::write(&file, "old\n").unwrap();
    let path = JsString::from(file.to_str().unwrap());
    let truncated = Notify::new();
    let write = pi_coding_agent::with_file_mutation_queue(&path, || async {
        std::fs::write(&file, "one\n").unwrap();
        truncated.notify_one();
        tokio::time::sleep(Duration::from_millis(200)).await;
        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
    });
    let read = async {
        truncated.notified().await;
        ReadTool::new(directory.path().to_str().unwrap())
            .execute(
                "call".into(),
                json!({"path": path.clone(), "offset": 3, "limit": 1}),
                None,
                Arc::new(|_| Ok(())),
                None,
            )
            .await
    };
    let (written, result) = tokio::join!(write, read);
    written.unwrap();
    assert!(text(&result.unwrap()).to_utf8().unwrap().starts_with("three"));
}

#[tokio::test]
async fn read_waits_for_a_write_that_has_not_created_the_file_yet() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("new.md");
    let path = JsString::from(file.to_str().unwrap());
    let started = Notify::new();
    let write = pi_coding_agent::with_file_mutation_queue(&path, || async {
        started.notify_one();
        tokio::time::sleep(Duration::from_millis(200)).await;
        std::fs::write(&file, "created\n").unwrap();
    });
    let read = async {
        started.notified().await;
        ReadTool::new(directory.path().to_str().unwrap())
            .execute(
                "call".into(),
                json!({"path": path.clone()}),
                None,
                Arc::new(|_| Ok(())),
                None,
            )
            .await
    };
    let (written, result) = tokio::join!(write, read);
    written.unwrap();
    assert!(text(&result.unwrap()).to_utf8().unwrap().starts_with("created"));
}

#[path = "read_tool/part_1.rs"]
mod part_1;
