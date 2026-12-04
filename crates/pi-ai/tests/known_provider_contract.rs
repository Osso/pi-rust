//! Check the ordered KnownProvider list against frozen types.ts, minus retired providers.
use crate::shared_oracle as oracle;

#[test]
fn known_provider_literals_match_the_actual_frozen_export() {
    let mut source = oracle::TsOracle::spawn("known-provider-contract-oracle.mts", "packages/ai/src/types.ts");
    let expected: serde_json::Value = source.request(&serde_json::json!({}));
    let retained = expected
        .as_array()
        .expect("KnownProvider literals")
        .iter()
        .map(|id| id.as_str().expect("provider ID"))
        .filter(|id| !matches!(*id, "amazon-bedrock" | "github-copilot" | "mistral"))
        .collect::<Vec<_>>();
    assert_eq!(pi_ai::types::KNOWN_PROVIDERS.as_slice(), retained);
}
