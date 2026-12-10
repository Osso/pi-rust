//! Validated names of configured Claude subscription accounts.
use pi_js_compat::{
    callback_error::CallbackError,
    js_json::{JsString, JsValue},
};
use std::collections::HashSet;

pub fn validate_names(names: &[JsString]) -> std::result::Result<(), CallbackError> {
    let mut unique = HashSet::new();
    for name in names {
        let valid = name
            .units()
            .first()
            .is_some_and(|c| *c <= 127 && (*c as u8).is_ascii_alphanumeric())
            && name
                .units()
                .iter()
                .all(|c| *c <= 127 && ((*c as u8).is_ascii_alphanumeric() || *c == 95 || *c == 45));
        if !valid {
            return Err(CallbackError::new(
                "Invalid profile name: use letters, digits, underscores or hyphens",
            ));
        }
        if !unique.insert(name) {
            return Err(CallbackError::new("Duplicate profile name"));
        }
    }
    Ok(())
}

pub fn configured_names(settings: &JsValue) -> std::result::Result<Option<Vec<JsString>>, CallbackError> {
    let Some(names) = settings.get("accountProfiles") else {
        return Ok(None);
    };
    let names = names
        .as_array()
        .ok_or_else(|| CallbackError::new("provider.accountProfiles must be an ordered list of profile names"))?;
    let names = names
        .iter()
        .map(|name| {
            name.as_string()
                .cloned()
                .ok_or_else(|| CallbackError::new("Invalid profile name: use letters, digits, underscores or hyphens"))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    validate_names(&names)?;
    Ok(Some(names))
}
