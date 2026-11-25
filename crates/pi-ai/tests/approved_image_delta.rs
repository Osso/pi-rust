use crate::shared_oracle as oracle;

use pi_ai::image_models::{get_image_model, get_image_models, get_image_providers};
use pi_ai::types::ImagesModel;
use serde_json::{Value, json};

const PROVIDER: &str = "openrouter";
const MODEL: &str = "google/gemini-2.5-flash-image";

fn unchanged_fields(model: &ImagesModel, original: &ImagesModel) -> Value {
    json!({"name":model.name == original.name,"input":model.input == original.input,
        "output":model.output == original.output,"cost":model.cost == original.cost})
}

fn native_mutation(getter: &str) -> Value {
    let original = get_image_model(PROVIDER, MODEL).unwrap();
    let mut owned = if getter == "single" {
        get_image_model(PROVIDER, MODEL).unwrap()
    } else {
        get_image_models(PROVIDER)
            .into_iter()
            .find(|model| model.id == MODEL)
            .unwrap()
    };
    owned.name = "caller-owned name".into();
    owned.input.clear();
    owned.output.clear();
    owned.cost.rates.input = 999.0;
    assert_ne!(&owned, &original);
    let mut providers = get_image_providers();
    let original_providers = providers.clone();
    providers.clear();
    let mut models = get_image_models(PROVIDER);
    let original_count = models.len();
    models.clear();
    json!({"mutation":{
        "single":unchanged_fields(&get_image_model(PROVIDER, MODEL).unwrap(), &original),
        "list":unchanged_fields(&get_image_models(PROVIDER).into_iter().find(|model| model.id == MODEL).unwrap(), &original)},
        "providersIndependent":get_image_providers() == original_providers,
        "modelsIndependent":get_image_models(PROVIDER).len() == original_count})
}

fn source_mutation(getter: &str) -> Value {
    let mut ts = oracle::TsOracle::spawn("approved-images-oracle.mjs", "packages/ai/src/image-models.ts");
    ts.request(&json!({"getter":getter}))
}

fn expected() -> Value {
    let fields = json!({"name":true,"input":true,"output":true,"cost":true});
    json!({"mutation":{"single":fields,"list":fields},"providersIndependent":true,"modelsIndependent":true})
}

#[test]
fn image_getters_match_pinned_copy_isolation_for_scalar_nested_and_list_mutations() {
    for getter in ["single", "list"] {
        assert_eq!(source_mutation(getter), expected(), "source {getter}");
        assert_eq!(native_mutation(getter), expected(), "native {getter}");
    }
}
