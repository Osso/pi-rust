#[path = "../src/mermaid.rs"]
mod mermaid;

use serde_json::Value;
use std::process::Command;

#[test]
fn normal_diagrams_match_locked_js() {
    let diagrams = [
        "graph TD\n A --> B",
        "flowchart LR\n A[Start] --> B[Done]",
        "sequenceDiagram\n Alice->>Bob: Hello\n Bob-->>Alice: Hi",
        "stateDiagram-v2\n [*] --> Idle\n Idle --> Running",
        "classDiagram\n Animal <|-- Dog",
        "erDiagram\n CUSTOMER ||--o{ ORDER : places",
        "flowchart LR\n A[你好] --> B[café]",
        "flowchart LR\n A[🙂] --> B[Done]",
        "flowchart LR\n A[é] --> B[e\u{301}]",
        "flowchart LR\n A[👩‍💻] --> B[👨‍👩‍👧‍👦]",
        "flowchart RL\n A[👩‍💻] --> B[e\u{301}]",
        "sequenceDiagram\n Alice->>Bob: 👩‍💻 e\u{301}",
        "flowchart LR\n A[👩‍💻👩‍💻👩‍💻👩‍💻👩‍💻👩‍💻👩‍💻👩‍💻👩‍💻👩‍💻👩‍💻👩‍💻👩‍💻] --> B[Done]",
    ];
    compare_with_oracle(&diagrams);
}

fn render_with_locked_js(diagrams: &[&str]) -> Vec<Value> {
    let script = r#"
import {render} from '/home/osso/.worktrees/pi-rust-source-532f7d12/node_modules/grok-mermaid/dist/index.js';
console.log(JSON.stringify(JSON.parse(process.argv[1]).map(diagram => render(diagram))));
"#;
    let output = Command::new("node")
        .args(["--input-type=module", "-e", script])
        .arg(serde_json::to_string(diagrams).unwrap())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn compare_with_oracle(diagrams: &[&str]) {
    let expected = render_with_locked_js(diagrams);
    assert_eq!(diagrams.len(), expected.len());
    for (&diagram, expected) in diagrams.iter().zip(expected) {
        let actual = mermaid::render(diagram).unwrap();
        assert_eq!(serde_json::json!(actual.plain_lines), expected["plain"], "{diagram}");
        assert_eq!(actual.width, expected["width"], "{diagram}");
        assert_eq!(serde_json::json!(actual.warnings), expected["warnings"], "{diagram}");
        let styled: Vec<Vec<Value>> = actual
            .styled_lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| {
                        let cls = match span.style {
                            mermaid::Style::Empty => "none",
                            mermaid::Style::Border => "border",
                            mermaid::Style::Text => "text",
                            mermaid::Style::Edge => "edge",
                            mermaid::Style::EdgeLabel => "edgeLabel",
                        };
                        serde_json::json!({"text": span.text, "cls": cls})
                    })
                    .collect()
            })
            .collect();
        assert_eq!(serde_json::json!(styled), expected["styled"], "{diagram}");
    }
}

#[test]
fn diagram_labels_strip_terminal_controls() {
    compare_with_oracle(&["flowchart LR\n A[hello\u{001b}[31m] --> B[done]"]);
}

#[test]
fn unsupported_and_empty_input_return_none() {
    for source in ["", "pie\n title Pets\n \"Dogs\" : 4"] {
        assert!(mermaid::render(source).is_none());
    }
}

#[test]
fn streaming_and_warning_outputs_match_locked_js() {
    compare_with_oracle(&[
        "flowchart TD\n A --> B\n ?bad",
        "flowchart TD\n A --> B\n A nonsense",
        "flowchart TD\n A --> B\n B -->",
        "flowchart TD\n A --> B\n C[unfinished",
        "flowchart TD\n A --> B\n ?bad\n B -->\n C((unfinished",
        "flowchart TD\n A --> B\n C[(unfinished",
        "stateDiagram-v2\n [*] --> Idle\n Idle -->",
        "classDiagram\n Animal <|-- Dog\n class",
        "erDiagram\n CUSTOMER ||--o{ ORDER : places\n CUSTOMER ||--",
        "sequenceDiagram\n Alice->>Bob: Hello\n Alice->>",
    ]);
}

#[test]
fn strict_streaming_retry_produces_art() {
    let source = "sequenceDiagram\n Alice->>Bob: Hello\n Alice->>";
    assert!(
        mermaid::render(source).is_some(),
        "incomplete final line must be dropped"
    );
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
