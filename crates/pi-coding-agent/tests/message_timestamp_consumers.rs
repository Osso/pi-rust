use pi_js_compat::date::time_clip_millis;

#[test]
fn time_clip_rejects_invalid_dates_without_narrowing_message_numbers() {
    for timestamp in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 8_640_000_000_000_001.0] {
        assert_eq!(time_clip_millis(timestamp), None);
    }
    assert_eq!(time_clip_millis(-12.75), Some(-12));
    assert_eq!(time_clip_millis(12.75), Some(12));
    assert_eq!(time_clip_millis(-0.0), Some(0));
}
