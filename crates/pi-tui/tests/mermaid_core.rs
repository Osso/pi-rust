#[path = "../src/mermaid.rs"]
mod mermaid;

#[test]
fn unsupported_and_empty_input_return_none() {
    for source in ["", "pie\n title Pets\n \"Dogs\" : 4"] {
        assert!(mermaid::render(source).is_none());
    }
}

#[test]
fn strict_streaming_retry_produces_art() {
    let source = "sequenceDiagram\n Alice->>Bob: Hello\n Alice->>";
    let art = mermaid::render(source).expect("incomplete final line must be dropped");
    assert!(art.styled_lines.iter().any(|line| {
        let text: String = line.spans.iter().map(|span| span.text.as_str()).collect();
        text.contains("Hello")
    }));
}

#[test]
fn oversized_strict_diagram_does_not_retry() {
    let mut source = String::from("sequenceDiagram\n");
    for n in 0..128 {
        source.push_str(&format!("participant P{n}\n"));
    }
    source.push_str("participant Extra");
    assert!(mermaid::render(&source).is_none());
}
