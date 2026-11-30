#[path = "support/oracle.rs"]
mod oracle;

use pi_coding_agent::cli::server_load::{MachineLoadSampler, parse_load};
use pi_js_compat::js_json::parse_lossless;
use serde_json::{Value, json};

#[test]
fn load_parser_matches_the_pinned_typescript_module() {
    let cases = [
        None,
        Some(json!(null)),
        Some(json!([])),
        Some(json!(false)),
        Some(json!({"cpu":0,"memory":100})),
        Some(json!({"cpu":12.5,"memory":43.25})),
        Some(json!({"cpu":-0.1,"memory":25})),
        Some(json!({"cpu":101,"memory":25})),
        Some(json!({"cpu":"25","memory":25})),
        Some(json!({"cpu":25})),
    ];
    let mut source = oracle::TsOracle::spawn("server-load-oracle.ts", "packages/coding-agent/src/cli/server-load.ts");

    for (id, value) in cases.iter().enumerate() {
        let request = value
            .as_ref()
            .map_or_else(|| json!({"id":id}), |value| json!({"id":id,"value":value}));
        let expected: Value = source.request(&request);
        let js_value = value
            .as_ref()
            .map(|value| parse_lossless(value.to_string()).expect("load input parses"));
        let actual = parse_load(js_value.as_ref());
        if expected["load"].is_null() {
            assert!(actual.is_none(), "load input {value:?}");
        } else {
            let actual = actual.expect("valid TypeScript load has a Rust load");
            assert_eq!(actual.cpu, expected["load"]["cpu"].as_f64().unwrap());
            assert_eq!(actual.memory, expected["load"]["memory"].as_f64().unwrap());
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_sampler_returns_whole_percentages() {
    let mut sampler = MachineLoadSampler::new();
    for _ in 0..2 {
        let load = sampler
            .sample()
            .expect("Linux procfs load sample succeeds")
            .expect("Linux procfs load is available");
        for percentage in [load.cpu, load.memory] {
            assert!(percentage.is_finite());
            assert_eq!(percentage.fract(), 0.0);
            assert!((0.0..=100.0).contains(&percentage));
        }
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_platforms_do_not_report_load() {
    let mut sampler = MachineLoadSampler::new();
    assert!(
        sampler
            .sample()
            .expect("unsupported platform is not an error")
            .is_none()
    );
}
