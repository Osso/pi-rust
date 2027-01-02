use super::*;

#[test]
fn context_usage_estimate_fields_remain_publicly_mutable() {
    let mut estimate = ContextUsageEstimate {
        tokens: 1.0,
        usage_tokens: 2.0,
        trailing_tokens: 3.0,
        last_usage_index: None,
    };
    estimate.last_usage_index = Some(4.0);
    assert_eq!(estimate.last_usage_index, Some(4.0));
}
