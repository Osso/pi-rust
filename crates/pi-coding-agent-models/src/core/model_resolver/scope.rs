//! Model scope resolution: `--models` globs and exact patterns to scoped models with diagnostics.

use super::*;

fn contains_glob_characters(pattern: &JsString) -> bool {
    ['*', '?', '['].iter().any(|unit| pattern.contains(*unit))
}

/// Model references match case-insensitively; `/` is not a path separator in references.
fn compile_model_glob(pattern: &JsString) -> Option<Minimatch> {
    let options = MinimatchOptions {
        nocase: true,
        ..Default::default()
    };
    compile_minimatch(pattern.replace("/", "\0"), &options)
}

fn matches_model_glob(reference: &JsString, glob: &Minimatch) -> bool {
    glob.matches(reference.replace("/", "\0"), false)
}

fn matching_glob_models<'a>(models: &'a [Model], pattern: &JsString) -> Vec<&'a Model> {
    let Some(glob) = compile_model_glob(pattern) else {
        return Vec::new();
    };
    models
        .iter()
        .filter(|model| {
            let model_id = JsString::from(model.id.as_str());
            matches_model_glob(&js_format!("{}/{}", model.provider, model.id), &glob)
                || matches_model_glob(&model_id, &glob)
        })
        .collect()
}

/// Resolves scope patterns against a fixed model list.
pub fn resolve_model_scope_from_models(patterns: &[JsString], models: &[Model]) -> ResolveModelScopeResult {
    let mut scoped_models: Vec<ScopedModel> = Vec::new();
    let mut diagnostics: Vec<ModelScopeDiagnostic> = Vec::new();

    for pattern in patterns {
        if contains_glob_characters(pattern) {
            let (matching, thinking_level) = resolve_glob_pattern(pattern, models, &mut diagnostics);
            if matching.is_empty() {
                diagnostics.push(no_match_diagnostic(pattern));
            }
            for model in matching {
                push_unique(&mut scoped_models, model, thinking_level);
            }
            continue;
        }

        let parsed = parse_model_pattern(pattern, models, ParseModelPatternOptions::default());
        if let Some(warning) = parsed.warning {
            diagnostics.push(ModelScopeDiagnostic {
                diagnostic_type: "warning",
                message: warning,
                pattern: pattern.clone(),
            });
        }
        match parsed.model {
            Some(model) => push_unique(&mut scoped_models, model, parsed.thinking_level),
            None => diagnostics.push(no_match_diagnostic(pattern)),
        }
    }

    ResolveModelScopeResult {
        scoped_models,
        diagnostics,
    }
}

fn resolve_glob_pattern(
    pattern: &JsString,
    models: &[Model],
    diagnostics: &mut Vec<ModelScopeDiagnostic>,
) -> (Vec<Model>, Option<ThinkingLevel>) {
    if let Some(model) = find_exact_model_reference_match(pattern, models) {
        return (vec![model], None);
    }
    let split = pattern.units().iter().rposition(|unit| *unit == b':' as u16);
    let suffix = split.map(|colon| pattern.slice(colon + 1, pattern.len()));
    let level = suffix.as_ref().and_then(parse_thinking_level);
    if let Some(colon) = split
        && level.is_some()
        && let Some(model) = find_exact_model_reference_match(&pattern.slice(0, colon), models)
    {
        return (vec![model], level);
    }
    let matching: Vec<_> = matching_glob_models(models, pattern).into_iter().cloned().collect();
    if !matching.is_empty() {
        return (matching, None);
    }
    let (Some(colon), Some(suffix)) = (split, suffix) else {
        return (matching, None);
    };
    let matching: Vec<_> = matching_glob_models(models, &pattern.slice(0, colon))
        .into_iter()
        .cloned()
        .collect();
    if !matching.is_empty() && level.is_none() {
        diagnostics.push(ModelScopeDiagnostic {
            diagnostic_type: "warning",
            message: js_format!(
                "Invalid thinking level \"{}\" in pattern \"{}\". Using default instead.",
                suffix,
                pattern
            ),
            pattern: pattern.clone(),
        });
    }
    (matching, level)
}

fn no_match_diagnostic(pattern: &JsString) -> ModelScopeDiagnostic {
    ModelScopeDiagnostic {
        diagnostic_type: "warning",
        message: js_format!("No models match pattern \"{}\"", pattern),
        pattern: pattern.to_owned(),
    }
}

fn push_unique(scoped_models: &mut Vec<ScopedModel>, model: Model, thinking_level: Option<ThinkingLevel>) {
    if scoped_models
        .iter()
        .any(|scoped| models_are_equal(Some(&scoped.model), Some(&model)))
    {
        return;
    }
    scoped_models.push(ScopedModel { model, thinking_level });
}

/// Resolves scope patterns against available models, or the full catalog when requested.
pub fn resolve_model_scope_with_diagnostics(
    patterns: &[JsString],
    registry: &dyn ModelResolverRegistry,
    options: Option<ResolveModelScopeOptions>,
) -> Result<ResolveModelScopeResult, NativeNodeError> {
    if patterns.is_empty() {
        return Ok(ResolveModelScopeResult::default());
    }
    let models = if options.is_some_and(|options| options.include_unauthenticated) {
        registry.get_all()
    } else {
        registry.get_available()?
    };
    Ok(resolve_model_scope_from_models(patterns, &models))
}

/// Resolves scope patterns without printing; startup owns diagnostic presentation.
pub fn resolve_model_scope(
    patterns: &[JsString],
    registry: &dyn ModelResolverRegistry,
    options: Option<ResolveModelScopeOptions>,
) -> Result<Vec<ScopedModel>, NativeNodeError> {
    Ok(resolve_model_scope_with_diagnostics(patterns, registry, options)?.scoped_models)
}
