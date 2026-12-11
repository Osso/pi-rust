//! Update snapshots keyed by id, each entry with the JSON text clients compare.
//!
//! Every update poll rebuilds all session and question summaries, and most are unchanged.
//! An entry equal to the previous poll's entry, keys in the same order, has the same JSON
//! text, so that text is reused instead of serializing the entry again.
use indexmap::IndexMap;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, stringify_lossless};

pub(super) type SnapshotEntry = (String, JsValue);
pub(super) type UpdateSnapshot = IndexMap<JsString, SnapshotEntry>;

pub(super) fn snapshot_entries(entries: Vec<JsObject>, id_key: &str, previous: &UpdateSnapshot) -> UpdateSnapshot {
    entries
        .into_iter()
        .filter_map(|entry| {
            let id = entry.get(id_key)?.as_string()?.clone();
            let value = JsValue::Object(entry);
            let text = match previous.get(&id) {
                Some((text, prior)) if same_json_text(prior, &value) => text.clone(),
                _ => stringify_lossless(&value),
            };
            Some((id, (text, value)))
        })
        .collect()
}

/// True when both values serialize to the same JSON text: equal scalars, and arrays and
/// objects with equal members in the same order. NaN is never equal, so it is serialized.
fn same_json_text(left: &JsValue, right: &JsValue) -> bool {
    let mut pending = vec![(left, right)];
    while let Some(pair) = pending.pop() {
        match pair {
            (JsValue::Null, JsValue::Null) => {}
            (JsValue::Bool(left), JsValue::Bool(right)) if left == right => {}
            (JsValue::Number(left), JsValue::Number(right)) if left == right => {}
            (JsValue::String(left), JsValue::String(right)) if left == right => {}
            (JsValue::Array(left), JsValue::Array(right)) if left.len() == right.len() => {
                pending.extend(left.iter().zip(right));
            }
            (JsValue::Object(left), JsValue::Object(right)) if left.len() == right.len() => {
                for ((left_key, left_value), (right_key, right_value)) in left.iter().zip(right) {
                    if left_key != right_key {
                        return false;
                    }
                    pending.push((left_value, right_value));
                }
            }
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::js_json;

    fn entries(values: &[JsValue]) -> Vec<JsObject> {
        values.iter().map(|value| value.as_object().unwrap().clone()).collect()
    }

    #[test]
    fn each_entry_text_is_its_current_json_whether_reused_or_rebuilt() {
        let first = [
            js_json!({"questionId":"a1","state":"pending","answers":{"Deploy?":["Yes"]}}),
            js_json!({"questionId":"a2","state":"pending","n":1}),
        ];
        let previous = snapshot_entries(entries(&first), "questionId", &UpdateSnapshot::new());
        let second = [
            // a1 changes deep inside an array below; a2 has the same members in another order.
            js_json!({"questionId":"a1","state":"pending","answers":{"Deploy?":["Yes"]}}),
            js_json!({"questionId":"a2","n":1,"state":"pending"}),
        ];
        let mut changed = entries(&second);
        changed[0].insert("answers".into(), js_json!({"Deploy?":["No"]}));
        let mut nan = js_json!({"questionId":"a3"}).as_object().unwrap().clone();
        nan.insert("n".into(), JsValue::Number(f64::NAN));
        let previous_with_nan = snapshot_entries(vec![nan.clone()], "questionId", &UpdateSnapshot::new());
        let current = snapshot_entries(changed, "questionId", &previous);
        for (_, (text, value)) in &current {
            assert_eq!(text, &stringify_lossless(value));
        }
        assert_ne!(current["a1"].0, previous["a1"].0, "a changed answer has new text");
        assert_ne!(current["a2"].0, previous["a2"].0, "member order is part of the text");
        let unchanged = snapshot_entries(entries(&first), "questionId", &previous);
        assert_eq!(unchanged["a1"].0, previous["a1"].0);
        let nan_again = snapshot_entries(vec![nan], "questionId", &previous_with_nan);
        assert_eq!(nan_again["a3"].0, stringify_lossless(&nan_again["a3"].1));
    }
}
