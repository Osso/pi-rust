use std::fs::{self, OpenOptions};
use std::io::{BufRead, Write};
use std::thread;

use serde_json::Value;

fn main() {
    if let Err(error) = run() {
        eprintln!("server spoke-link fixture failed: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let marker = std::env::var("PI_SERVER_LINK_TEST_MARKER")?;
    let result_path = std::env::var("PI_SERVER_LINK_TEST_RESULT")?;
    let mut marker_file = OpenOptions::new().create(true).append(true).open(&marker)?;
    writeln!(marker_file, "started")?;
    drop(marker_file);
    let attempt = fs::read_to_string(marker)?.lines().count();

    let mut hello = String::new();
    std::io::stdin().lock().read_line(&mut hello)?;
    if attempt == 1 {
        return Ok(());
    }

    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();
    writeln!(
        stdout,
        "{}",
        serde_json::json!({"type":"link_hello_ack","version":1,"hostId":"fake-hub"})
    )?;
    writeln!(
        stdout,
        "{}",
        serde_json::json!({
            "client":"probe",
            "id":"probe-hello",
            "type":"hello",
            "version":1
        })
    )?;
    stdout.flush()?;

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let line = line?;
        let value: Value = serde_json::from_str(&line)?;
        if value.get("id").and_then(Value::as_str) == Some("probe-hello") {
            fs::write(result_path, format!("{line}\n"))?;
            break;
        }
    }
    thread::park();
    Ok(())
}
