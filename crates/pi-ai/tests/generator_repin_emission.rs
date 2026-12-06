use pi_ai::model_catalog_generator::{Generator, HttpResponse};
use pi_js_compat::{
    js_json,
    js_json::{JsString, JsValue, stringify_lossless},
};
use std::path::{Path, PathBuf};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "pi-emission-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for directory in [
            "scripts",
            "src/providers",
            "crates/pi-ai/data/providers",
            "crates/pi-ai/src/providers",
        ] {
            std::fs::create_dir_all(path.join(directory)).unwrap();
        }
        Self(path)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn responses(model: JsValue) -> JsValue {
    js_json!({"https://models.dev/api.json":{"body":{"anthropic":{"models":{"fixture":model}}}},"https://openrouter.ai/api/v1/models":{"body":{"data":[]}},"https://ai-gateway.vercel.sh/v1/models":{"body":{"data":[]}}})
}

#[test]
fn emission_rejects_injection_nonfinite_wrong_typed_literals_and_opaque_surrogates() {
    for (field, value, expected_field) in [
        ("name", js_json!("quote\"break"), "name"),
        ("name", js_json!("raw\nline"), "name"),
        ("cost", js_json!({"input":"1+2"}), "cost.input"),
        ("cost", js_json!({"input":"++1"}), "cost.input"),
        ("cost", js_json!({"input":"--1"}), "cost.input"),
        ("cost", js_json!({"input":"-+1"}), "cost.input"),
        ("cost", js_json!({"input":"NaN"}), "cost.input"),
        ("cost", js_json!({"input":"Infinity"}), "cost.input"),
        ("cost", js_json!({"input":"true"}), "cost.input"),
        ("limit", js_json!({"context":"'text'"}), "contextWindow"),
        ("cost", js_json!({"input":{"toString":0}}), "cost.input"),
    ] {
        let root = Sandbox::new();
        let mut model = js_json!({"tool_call":true,"name":"fixture"});
        model[field] = value;
        let responses = responses(model);
        let mut fetch = |url: &str| {
            Ok(HttpResponse {
                status: 200,
                body: stringify_lossless(&responses[url]["body"]),
            })
        };
        let error = Generator::new(&mut fetch)
            .generate(root.path())
            .expect_err("invalid emission must never poison a catalog");
        let rendered = error.to_string();
        assert!(
            rendered.contains("anthropic") && rendered.contains("fixture") && rendered.contains(expected_field),
            "missing provider/model/field in {rendered}"
        );
        assert!(!root.path().join("crates/pi-ai/data/providers/anthropic.json").exists());
    }
    let root = Sandbox::new();
    let id = JsString::from_utf16(vec![0xd800]);
    let mut responses = responses(js_json!({"tool_call":true}));
    responses["https://models.dev/api.json"]["body"]["anthropic"]["models"] =
        JsValue::Object([(id, js_json!({"tool_call":true}))].into_iter().collect());
    let mut fetch = |url: &str| {
        Ok(HttpResponse {
            status: 200,
            body: stringify_lossless(&responses[url]["body"]),
        })
    };
    let error = Generator::new(&mut fetch)
        .generate(root.path())
        .expect_err("opaque ID must reject lone units");
    assert!(error.to_string().contains("id"), "{error}");
}

#[test]
fn http_catalogs_keep_tool_models_with_source_specific_fields() {
    let root = Sandbox::new();
    let responses = js_json!({
        "https://models.dev/api.json":{"body":{}},
        "https://openrouter.ai/api/v1/models":{"body":{"data":[
            {"id":"vendor/vision","name":"Vision","supported_parameters":["tools","reasoning"],
             "architecture":{"modality":"text+image->text"},"context_length":200000,
             "top_provider":{"max_completion_tokens":8192},
             "pricing":{"prompt":"0.000001","completion":"0.000002","input_cache_read":"0.0000001"}},
            {"id":"vendor/plain","name":"Plain","supported_parameters":["temperature"]}
        ]}},
        "https://ai-gateway.vercel.sh/v1/models":{"body":{"data":[
            {"id":"gateway/unnamed","tags":["tool-use","vision"],"context_window":64000,"max_tokens":4000,
             "pricing":{"input":"0.000003","output":"0.000015"}},
            {"id":"gateway/chat","name":"Chat","tags":["reasoning"]}
        ]}}
    });
    let mut fetch = |url: &str| {
        Ok(HttpResponse {
            status: 200,
            body: stringify_lossless(&responses[url]["body"]),
        })
    };
    Generator::new(&mut fetch)
        .generate(root.path())
        .expect("catalog generation");
    let read = |provider: &str| -> serde_json::Value {
        let path = root.path().join(format!("crates/pi-ai/data/providers/{provider}.json"));
        serde_json::from_str(&std::fs::read_to_string(&path).expect("provider catalog")).expect("catalog json")
    };
    let openrouter = read("openrouter").to_string();
    assert!(openrouter.contains("\"vendor/vision\""), "{openrouter}");
    assert!(!openrouter.contains("vendor/plain"), "{openrouter}");
    for expected in [
        "\"api\":\"openai-completions\"",
        "\"baseUrl\":\"https://openrouter.ai/api/v1\"",
        "\"reasoning\":true",
        "\"input\":[\"text\",\"image\"]",
        "\"contextWindow\":200000",
        "\"maxTokens\":8192",
        "\"input\":1",
        "\"output\":2",
    ] {
        assert!(openrouter.contains(expected), "{expected} missing in {openrouter}");
    }
    let gateway = read("vercel-ai-gateway").to_string();
    assert!(!gateway.contains("gateway/chat"), "{gateway}");
    for expected in [
        "\"name\":\"gateway/unnamed\"",
        "\"api\":\"anthropic-messages\"",
        "\"baseUrl\":\"https://ai-gateway.vercel.sh\"",
        "\"reasoning\":false",
        "\"input\":[\"text\",\"image\"]",
        "\"contextWindow\":64000",
        "\"maxTokens\":4000",
        "\"output\":15",
    ] {
        assert!(gateway.contains(expected), "{expected} missing in {gateway}");
    }
}
