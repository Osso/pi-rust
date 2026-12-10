use super::*;

#[tokio::test]
async fn streaming_panel_retains_raw_typed_units_until_backspace() {
    native(&json!({"command":"overlay-streaming","scripts":[{"rawPanelProbe":true}]})).await;
}

#[test]
fn timestamp_normalization_preserves_exact_padding_and_hour_width() {
    let border = "\x1b[38;2;59;32;32m│\x1b[39m";
    for hour in 1..=12 {
        let mut short = json!(format!("[{hour}:02:03 AM]   {border}"));
        let mut padded = json!(format!(
            "[{hour:02}:59:58 PM]{}{}",
            " ".repeat(if hour < 10 { 2 } else { 3 }),
            border
        ));
        normalize_timestamps(&mut short);
        normalize_timestamps(&mut padded);
        assert_eq!(short, padded, "hour {hour}");
        assert_eq!(
            short,
            json!(format!(
                "[<local-time>]{}{border}",
                " ".repeat(if hour < 10 { 2 } else { 3 })
            ))
        );
        let mut wrong = json!(format!("[{hour:02}:59:58 PM]         {border}"));
        normalize_timestamps(&mut wrong);
        assert_ne!(short, wrong, "extra padding must remain observable");
    }
}

#[test]
#[should_panic(expected = "one-digit timestamp needs one padding space")]
fn timestamp_normalization_rejects_missing_padding() {
    normalize_timestamps(&mut json!("[1:02:03 AM]\x1b[38;2;59;32;32m│\x1b[39m"));
}

#[tokio::test(start_paused = true)]
async fn stack_mounts_later_layers_at_absolute_four_hundred_ms_deadlines() {
    let request = json!({"command":"overlay-stack","mountClock":true,"scripts":[{"delay":200},{"delay":100},{}]});
    let result = native(&request).await;
    let mounts = result["calls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|call| call[0] == "mount")
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        mounts,
        vec![json!(["mount", 0]), json!(["mount", 400]), json!(["mount", 800])]
    );
    assert_eq!(
        result["calls"].as_array().unwrap().last().unwrap(),
        &json!(["notify", "Closed in order: Overlay 1, Overlay 2, Overlay 3", "info"])
    );
}

// Post-pin TS 4f9e6f8a4; pinned TS throws RangeError for the negative fill repeat at widths <= 3.
#[tokio::test]
async fn stack_renders_clamped_fill_rows_at_width_three() {
    let script = json!({"width":3,"steps":[{"key":"\r"}]});
    let request = json!({"command":"overlay-stack","scripts":[script, script, script]});
    let result = native(&request).await;
    let sgr = regex::Regex::new("\x1b\\[[0-9;]*m").unwrap();
    let frames = result["calls"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|call| call[0] == "frames")
        .map(|call| {
            call[1]
                .as_array()
                .unwrap()
                .iter()
                .map(|line| sgr.replace_all(line.as_str().unwrap(), "").into_owned())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let (truncated, empty) = ("│.│", "│ │");
    let mut frame = vec!["╭─╮", truncated, truncated, empty];
    frame.extend([truncated; 5]);
    frame.extend([empty, truncated, "╰─╯"]);
    assert_eq!(frames, vec![frame; 6]);
}

#[tokio::test]
async fn overlay_streaming_renders_local_twelve_hour_timestamp() {
    let result = native(&json!({"command":"overlay-streaming","scripts":[{"width":80,"steps":[{"ms":2000}]}]})).await;
    let compact = serde_json::to_string(&result).unwrap();
    let pattern =
        regex::Regex::new(r"\[(?:[1-9]|1[0-2]):[0-5][0-9]:[0-5][0-9] [AP]M\] Streaming line 1\.\.\.").unwrap();
    assert!(pattern.is_match(&compact), "{compact}");
}
