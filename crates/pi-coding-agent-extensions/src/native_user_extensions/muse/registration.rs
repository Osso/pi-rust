use super::*;
use crate::core::{
    extensions::{
        ExtensionFactory,
        types::{ExtensionApi, ExtensionContext, HandlerError, ModelSelectEvent, ProviderConfig},
    },
    footer_data_provider::ExtensionStatus,
    model_registry::ProviderModelInput,
};
use pi_ai::{request::BoxFuture, types::Modality};

pub fn factory(agent_dir: PathBuf) -> ExtensionFactory {
    Arc::new(move |pi| {
        let api = pi.clone();
        let path = agent_dir.clone();
        Box::pin(async move {
            activate(api, path)
                .await
                .map_err(|e| HandlerError::new(format!("Muse: {e}")))
        })
    })
}

async fn activate(pi: ExtensionApi, path: PathBuf) -> Result<()> {
    let config = Config::load(&path)?;
    if !config.bin.try_exists()? || !config.home.join(".config/muse/auth.json").try_exists()? {
        return Ok(());
    }
    let models = tokio::time::timeout(Duration::from_secs(15), catalog(&config)).await??;
    let bridge = Bridge::new(config);
    let stream = bridge.clone();
    pi.register_provider(
        "muse",
        ProviderConfig {
            api: Some("muse".into()),
            base_url: Some("muse".into()),
            api_key: Some("muse-subscription".into()),
            models: Some(models),
            stream_simple: Some(Arc::new(move |model, context, options| {
                Ok(stream.stream(model.id, context, options.unwrap_or_default()))
            })),
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    register_usage(pi, bridge)
}

fn register_usage(pi: ExtensionApi, bridge: Arc<Bridge>) -> Result<()> {
    let selected = bridge.clone();
    pi.on_model_select(move |event: ModelSelectEvent, ctx| {
        let bridge = selected.clone();
        Box::pin(async move {
            status(&bridge, &ctx, event.model.provider == "muse").await?;
            Ok(None)
        }) as BoxFuture<'static, _>
    })?;
    pi.on_agent_end(move |_, ctx: ExtensionContext| {
        let bridge = bridge.clone();
        Box::pin(async move {
            bridge.agent_end(&ctx.session_manager()?.get_session_id().into());
            if ctx.model()?.is_some_and(|m| m.provider == "muse") {
                status(&bridge, &ctx, true).await?;
            }
            Ok(None)
        }) as BoxFuture<'static, _>
    })?;
    Ok(())
}

pub(super) async fn catalog(config: &Config) -> Result<Vec<ProviderModelInput>> {
    let empty = Context {
        messages: vec![],
        tools: None,
        system_prompt: None,
    };
    let mut host = Host::spawn(config, &config.home, &empty).await?;
    let list = host.command("model/list", json!({})).await?;
    if list["source"] != "providerCatalog" {
        return Err("Muse plan catalog unavailable".into());
    }
    let rows = list["models"]
        .as_array()
        .filter(|rows| !rows.is_empty())
        .ok_or("empty Muse plan catalog")?;
    rows.iter().map(model).collect()
}
fn model(row: &Value) -> Result<ProviderModelInput> {
    let mut levels = json!({"off":"none","ultra":null});
    let variants = row["variants"].as_array().ok_or("missing Muse efforts")?;
    for effort in ["minimal", "low", "medium", "high", "xhigh", "max"] {
        if variants.iter().any(|v| v == effort) {
            levels[effort] = json!(effort)
        } else {
            levels[effort] = Value::Null
        }
    }
    Ok(ProviderModelInput {
        id: row["modelId"].as_str().ok_or("missing Muse model id")?.into(),
        name: row["displayLabel"].as_str().ok_or("missing Muse model label")?.into(),
        api: None,
        base_url: None,
        headers: None,
        compat: None,
        reasoning: true,
        thinking_level_map: Some(serde_json::from_value(levels)?),
        input: vec![Modality::Text, Modality::Image],
        cost: Default::default(),
        context_window: (row["contextLimit"].as_f64().ok_or("missing Muse context limit")? * 0.95).floor(),
        max_tokens: row["outputLimit"].as_f64().ok_or("missing Muse output limit")?,
    })
}
async fn status(bridge: &Bridge, ctx: &ExtensionContext, selected: bool) -> std::result::Result<(), HandlerError> {
    let status = if selected {
        let output = bridge
            .config
            .command()
            .arg("usage")
            .output()
            .await
            .map_err(|e| HandlerError::new(e.to_string()))?;
        Some(ExtensionStatus::Text(
            usage(&String::from_utf8_lossy(&output.stdout))
                .ok_or_else(|| HandlerError::new("muse usage: missing plan percentages"))?
                .into(),
        ))
    } else {
        None
    };
    ctx.ui()?.set_status(&"muse".into(), status)?;
    Ok(())
}
pub(super) fn usage(text: &str) -> Option<String> {
    let percent = |label: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(label))?
            .split_once('%')?
            .0
            .trim()
            .parse::<u32>()
            .ok()
    };
    Some(format!(
        "Muse 5h {}% weekly {}%",
        percent("Window:")?,
        percent("Weekly:")?
    ))
}
