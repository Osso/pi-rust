use std::ops::ControlFlow;

use pi_coding_agent_base::server_wire::{DecodedFrame, FrameDecoder, MAX_FRAME_BYTES, ServerWireError};
use pi_js_compat::js_json::{JsValue, parse_lossless};

#[test]
fn server_decoder_rejects_frames_above_the_frozen_limit() {
    let mut oversized = b"{\"type\":\"small\"}\n".to_vec();
    oversized.extend(std::iter::repeat_n(b'x', MAX_FRAME_BYTES + 1));
    let mut frames = Vec::new();
    let error = FrameDecoder::default()
        .push(&oversized, |frame| {
            frames.push(frame);
            ControlFlow::Continue(())
        })
        .expect_err("oversized frame must close the stream");
    assert_eq!(
        frames,
        [DecodedFrame::Object(parse_lossless("{\"type\":\"small\"}").unwrap())]
    );
    assert_eq!(error, ServerWireError::FrameTooLarge);
    assert_eq!(error.to_string(), "Frame exceeds 64 MiB");
}

#[test]
fn server_decoder_reads_large_unicode_frame_and_later_invalid_and_valid_frames() {
    let text = "x\u{2028}".repeat(10_000_000);
    let mut wire = format!("{{\"type\":\"response\",\"id\":\"a\",\"data\":{{\"text\":\"{text}\"}}}}\r\n");
    wire.push_str("not json\n{\"type\":\"next\"}\n");
    let mut decoder = FrameDecoder::default();
    let started = std::time::Instant::now();
    let mut frames = Vec::new();
    for chunk in wire.as_bytes().chunks(65_536) {
        let flow = decoder
            .push(chunk, |frame| {
                frames.push(frame);
                ControlFlow::Continue(())
            })
            .unwrap();
        assert!(flow.is_continue());
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(frames.len(), 3);
    let DecodedFrame::Object(snapshot) = &frames[0] else {
        panic!("expected snapshot")
    };
    assert_eq!(
        snapshot.get("data").and_then(|data| data.get("text")),
        Some(&JsValue::String(text.into()))
    );
    assert_eq!(frames[1], DecodedFrame::Invalid("not json".into()));
    assert_eq!(
        frames[2],
        DecodedFrame::Object(parse_lossless("{\"type\":\"next\"}").unwrap())
    );
}
