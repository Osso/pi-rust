use pi_ai::image_models::{get_image_model, get_image_models, get_image_providers};
use pi_ai::types::Modality;

#[test]
fn providers_are_listed_in_catalog_order() {
    assert_eq!(get_image_providers(), vec!["openrouter"]);
}

#[test]
fn openrouter_catalog_is_present_with_generated_values() {
    let models = get_image_models("openrouter");
    assert!(models.iter().all(|model| model.api == "openrouter-images"));
    assert!(models.iter().all(|model| model.provider == "openrouter"));
    assert!(
        models
            .iter()
            .all(|model| model.base_url == "https://openrouter.ai/api/v1")
    );
}

#[test]
fn model_lookup_returns_generated_model_and_none_for_missing() {
    let model = get_image_model("openrouter", "black-forest-labs/flux.2-max").expect("generated model");
    assert_eq!(model.name, "Black Forest Labs: FLUX.2 Max");
    assert_eq!(model.input, vec![Modality::Text, Modality::Image]);
    assert_eq!(model.output, vec![Modality::Image]);
    assert_eq!(model.cost.rates.input, 0.0);
    assert_eq!(model.cost.rates.output, 0.0);
    assert_eq!(model.cost.rates.cache_read, 0.0);
    assert_eq!(model.cost.rates.cache_write, 0.0);

    let priced = get_image_model("openrouter", "google/gemini-3-pro-image").expect("priced model");
    assert_eq!(priced.name, "Google: Nano Banana Pro (Gemini 3 Pro Image)");
    assert_eq!(priced.output, vec![Modality::Image, Modality::Text]);
    assert_eq!(priced.cost.rates.input, 2.0);
    assert_eq!(priced.cost.rates.output, 12.0);
    assert_eq!(
        priced.cost.rates.cache_read.to_bits(),
        0x3fc9_9999_9999_9999,
        "catalog keeps the generated f64 value below 0.2"
    );
    assert_eq!(priced.cost.rates.cache_write, 0.375);

    let flash = get_image_model("openrouter", "google/gemini-2.5-flash-image").expect("flash image");
    assert_eq!(flash.cost.rates.cache_write.to_bits(), 0x3fb5_5555_5555_5556);
    let quality = get_image_model("openrouter", "x-ai/grok-imagine-image-quality").expect("quality image");
    assert_eq!(quality.name, "xAI: Grok Imagine Image Quality");

    let auto = get_image_model("openrouter", "openrouter/auto").expect("auto router");
    assert_eq!(auto.cost.rates.input, -1_000_000.0);
    assert_eq!(auto.cost.rates.output, -1_000_000.0);

    for removed in [
        "krea/krea-2-large",
        "krea/krea-2-medium",
        "krea/krea-2-medium-turbo",
        "microsoft/mai-image-2.5-pro",
        "openrouter/auto-beta",
        "qwen/qwen-image-3",
        "qwen/qwen-image-3-pro",
    ] {
        assert_eq!(get_image_model("openrouter", removed), None, "{removed}");
    }
    assert_eq!(get_image_model("openrouter", "missing/model"), None);
    assert_eq!(get_image_model("missing-provider", "openrouter/auto"), None);
}

#[test]
fn unknown_provider_has_no_models() {
    assert!(get_image_models("missing-provider").is_empty());
}

#[test]
fn catalog_models_are_distinct_and_sorted_by_id() {
    let models = get_image_models("openrouter");
    let mut ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted);
    ids.dedup();
    assert_eq!(ids.len(), models.len());
}

// Pinned catalog records; each row includes every varying field.
type ExpectedImage = (&'static str, &'static str, &'static str, &'static str, [f64; 4]);
const EXPECTED_IMAGES: &[ExpectedImage] = &[
    (
        "black-forest-labs/flux.2-flex",
        "Black Forest Labs: FLUX.2 Flex",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "black-forest-labs/flux.2-klein-4b",
        "Black Forest Labs: FLUX.2 Klein 4B",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "black-forest-labs/flux.2-max",
        "Black Forest Labs: FLUX.2 Max",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "black-forest-labs/flux.2-pro",
        "Black Forest Labs: FLUX.2 Pro",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "bytedance-seed/seedream-4.5",
        "ByteDance Seed: Seedream 4.5",
        "it",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "google/gemini-2.5-flash-image",
        "Google: Nano Banana (Gemini 2.5 Flash Image)",
        "it",
        "it",
        [0.3, 2.5, 0.03, 0.08333333333333334],
    ),
    (
        "google/gemini-3-pro-image",
        "Google: Nano Banana Pro (Gemini 3 Pro Image)",
        "it",
        "it",
        [2.0, 12.0, 0.19999999999999998, 0.375],
    ),
    (
        "google/gemini-3-pro-image-preview",
        "Google: Nano Banana Pro (Gemini 3 Pro Image Preview)",
        "it",
        "it",
        [2.0, 12.0, 0.19999999999999998, 0.375],
    ),
    (
        "google/gemini-3.1-flash-image",
        "Google: Nano Banana 2 (Gemini 3.1 Flash Image)",
        "it",
        "it",
        [0.5, 3.0, 0.0, 0.0],
    ),
    (
        "google/gemini-3.1-flash-image-preview",
        "Google: Nano Banana 2 (Gemini 3.1 Flash Image Preview)",
        "it",
        "it",
        [0.5, 3.0, 0.0, 0.0],
    ),
    (
        "google/gemini-3.1-flash-lite-image",
        "Google: Nano Banana 2 Lite (Gemini 3.1 Flash Lite Image)",
        "it",
        "it",
        [0.25, 1.5, 0.0, 0.0],
    ),
    (
        "microsoft/mai-image-2.5",
        "Microsoft: MAI-Image-2.5",
        "ti",
        "i",
        [5.0, 0.0, 0.0, 0.0],
    ),
    (
        "openai/gpt-5-image",
        "OpenAI: GPT-5 Image",
        "it",
        "it",
        [10.0, 10.0, 1.25, 0.0],
    ),
    (
        "openai/gpt-5-image-mini",
        "OpenAI: GPT-5 Image Mini",
        "it",
        "it",
        [2.5, 2.0, 0.25, 0.0],
    ),
    (
        "openai/gpt-5.4-image-2",
        "OpenAI: GPT-5.4 Image 2",
        "it",
        "it",
        [8.0, 15.0, 2.0, 0.0],
    ),
    (
        "openai/gpt-image-1",
        "OpenAI: GPT Image 1",
        "ti",
        "i",
        [10.0, 10.0, 1.25, 0.0],
    ),
    (
        "openai/gpt-image-1-mini",
        "OpenAI: GPT Image 1 Mini",
        "ti",
        "i",
        [2.5, 2.5, 0.25, 0.0],
    ),
    (
        "openai/gpt-image-2",
        "OpenAI: GPT Image 2",
        "ti",
        "i",
        [8.0, 8.0, 2.0, 0.0],
    ),
    (
        "openrouter/auto",
        "Auto Router",
        "ti",
        "ti",
        [-1000000.0, -1000000.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v3",
        "Recraft: Recraft V3",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4",
        "Recraft: Recraft V4",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4-pro",
        "Recraft: Recraft V4 Pro",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4-pro-vector",
        "Recraft: Recraft V4 Pro Vector",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4-vector",
        "Recraft: Recraft V4 Vector",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4.1",
        "Recraft: Recraft V4.1",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4.1-pro",
        "Recraft: Recraft V4.1 Pro",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4.1-pro-vector",
        "Recraft: Recraft V4.1 Pro Vector",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4.1-utility",
        "Recraft: Recraft V4.1 Utility",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4.1-utility-pro",
        "Recraft: Recraft V4.1 Utility Pro",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "recraft/recraft-v4.1-vector",
        "Recraft: Recraft V4.1 Vector",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "sourceful/riverflow-v2-fast",
        "Sourceful: Riverflow V2 Fast",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "sourceful/riverflow-v2-pro",
        "Sourceful: Riverflow V2 Pro",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "sourceful/riverflow-v2.5-fast",
        "Sourceful: Riverflow V2.5 Fast",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "sourceful/riverflow-v2.5-pro",
        "Sourceful: Riverflow V2.5 Pro",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
    (
        "x-ai/grok-imagine-image-quality",
        "xAI: Grok Imagine Image Quality",
        "ti",
        "i",
        [0.0, 0.0, 0.0, 0.0],
    ),
];

#[test]
fn image_catalog_full_records_match_literal_fixture() {
    let modalities = |pattern: &str| {
        pattern
            .chars()
            .map(|c| match c {
                't' => "text",
                'i' => "image",
                _ => unreachable!(),
            })
            .collect::<Vec<_>>()
    };
    let number = |value: f64| {
        if value.fract() == 0.0 {
            serde_json::json!(value as i64)
        } else {
            serde_json::json!(value)
        }
    };
    let models = get_image_models("openrouter");
    assert_eq!(models.len(), EXPECTED_IMAGES.len());
    for (model, &(id, name, input, output, rates)) in models.iter().zip(EXPECTED_IMAGES) {
        let expected = serde_json::json!({"id":id,"name":name,"api":"openrouter-images","provider":"openrouter","baseUrl":"https://openrouter.ai/api/v1","input":modalities(input),"output":modalities(output),"cost":{"input":number(rates[0]),"output":number(rates[1]),"cacheRead":number(rates[2]),"cacheWrite":number(rates[3])}});
        assert_eq!(serde_json::to_value(model).unwrap(), expected, "{id}");
        assert_eq!(get_image_model("openrouter", id).as_ref(), Some(model));
        let actual = &model.cost.rates;
        assert_eq!(
            [actual.input, actual.output, actual.cache_read, actual.cache_write].map(f64::to_bits),
            rates.map(f64::to_bits),
            "{id}"
        );
    }
}

#[test]
fn image_catalog_getters_return_independent_owned_records() {
    let id = "google/gemini-3-pro-image";
    let original = get_image_model("openrouter", id).unwrap();
    let mut single = get_image_model("openrouter", id).unwrap();
    let mut list = get_image_models("openrouter");
    single.name = "modified".into();
    single.cost.rates.input = 999.0;
    single.input.clear();
    let item = list.iter_mut().find(|m| m.id == id).unwrap();
    assert_eq!(*item, original);
    item.output.clear();
    item.name = "changed list".into();
    assert_ne!(single, *item);
    assert_eq!(get_image_model("openrouter", id).unwrap(), original);
    assert_eq!(
        get_image_models("openrouter").into_iter().find(|m| m.id == id),
        Some(original)
    );
}
