//! Project workers share inference through the host login, not the host's auth files.
use crate::cli::server_worker::{project_of_uid, read_projects_mapping};
use crate::core::auth_storage::{AuthStorage, GetApiKeyOptions};
use crate::utils::fs_watch::watch_with_error_handler;
use http_body_util::{BodyExt, Full, combinators::UnsyncBoxBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use notify::RecommendedWatcher;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::error::Error;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::net::{TcpStream, UnixListener, UnixStream};

const LOCAL: &str = "http://pi-project.invalid";
const SETTINGS_FILE: &str = "settings.json";
/// Host setting: project name to the upstream provider that must not get its requests.
const EXCLUDED_PROVIDERS: &str = "projectExcludedProviders";
const EXCLUDE_HEADER: &str = "x-pi-exclude-provider";
const INFERENCE_PATHS: [&str; 4] = [
    "/v1/chat/completions",
    "/v1/responses",
    "/v1/messages",
    "/v1/images/generations",
];
type Reply = Response<UnsyncBoxBody<Bytes, hyper::Error>>;

pub(in crate::cli) struct Relay {
    task: tokio::task::JoinHandle<()>,
    socket: PathBuf,
}
impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
        if let Err(e) = fs::remove_file(&self.socket) {
            eprintln!("pi project socket cleanup: {e}");
        }
    }
}

pub(super) fn start(path: &Path, enabled: bool) -> io::Result<Option<Relay>> {
    if !enabled {
        return Ok(None);
    }
    let dir = path.with_file_name("project-models");
    let config = agent_dir()?.join("models.json");
    if !config.try_exists()? {
        return Ok(None);
    }
    let config: Value = serde_json::from_slice(&fs::read(config)?)?;
    let Some(provider) = config.get("providers").and_then(|p| p.get("proxy")) else {
        return Ok(None);
    };
    let (catalog, authority) = project_catalog(provider)?;
    publish(&dir, "models", &catalog)?;
    bind_relay(&dir, "proxy.sock", |listener| {
        tokio::spawn(serve(listener, authority.into()))
    })
    .map(Some)
}

pub(super) fn watch_preferences(path: &Path, enabled: bool) -> io::Result<Option<RecommendedWatcher>> {
    if !enabled {
        return Ok(None);
    }
    let dir = std::path::absolute(agent_dir()?)?;
    let settings = dir.join(SETTINGS_FILE);
    let server_socket = path.to_owned();
    let watcher = watch_with_error_handler(
        &dir,
        move |_, changed| {
            if changed.as_deref() == Some(settings.as_path())
                && let Err(error) = publish_preferences(&server_socket)
            {
                eprintln!("pi project preferences publish: {error}");
            }
        },
        || eprintln!("pi project preferences: could not watch agent directory"),
    )
    .ok_or_else(|| io::Error::other(format!("Could not watch {}", dir.display())))?;
    publish_preferences(path)?;
    Ok(Some(watcher))
}

/// Gives managed projects the host's current defaults for their next sessions.
pub(in crate::cli) fn publish_preferences(server_socket: &Path) -> io::Result<()> {
    static PUBLISH_LOCK: Mutex<()> = Mutex::new(());
    // The watcher and set_default_model must each hold the lock from read through rename.
    let _guard = PUBLISH_LOCK
        .lock()
        .map_err(|_| io::Error::other("Project preferences publish lock poisoned"))?;
    log_unknown_excluded_projects();
    let preferences = read_project_preferences(&agent_dir()?.join(SETTINGS_FILE))?;
    publish(
        &server_socket.with_file_name("project-models"),
        "preferences",
        &preferences,
    )
}

fn agent_dir() -> io::Result<PathBuf> {
    let agent = crate::config::get_agent_dir().map_err(|e| io::Error::other(e.to_string()))?;
    Ok(PathBuf::from(agent.to_utf8_lossy()))
}

pub(in crate::cli) fn bind_relay(
    dir: &Path,
    name: &str,
    serve: impl FnOnce(UnixListener) -> tokio::task::JoinHandle<()>,
) -> io::Result<Relay> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o755))?;
    let socket = dir.join(name);
    if socket.try_exists()? {
        fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    // The host parent is private (0700); the launcher binds only this directory.
    fs::set_permissions(&socket, Permissions::from_mode(0o666))?;
    let task = serve(listener);
    Ok(Relay { task, socket })
}

fn read_host_settings(path: &Path) -> io::Result<Value> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(json!({})),
        Err(error) => Err(error),
    }
}

fn read_excluded_providers() -> io::Result<BTreeMap<String, String>> {
    let settings = read_host_settings(&agent_dir()?.join(SETTINGS_FILE))?;
    match settings.get(EXCLUDED_PROVIDERS) {
        Some(excluded) => Ok(serde_json::from_value(excluded.clone())?),
        None => Ok(BTreeMap::new()),
    }
}

/// A misspelled project name would exclude nothing without any sign.
fn log_unknown_excluded_projects() {
    let check = || -> io::Result<()> {
        let excluded = read_excluded_providers()?;
        if excluded.is_empty() {
            return Ok(());
        }
        let mapping = read_projects_mapping()?;
        let known = |name: &str| mapping.lines().any(|row| row.split_whitespace().next() == Some(name));
        for name in excluded.keys().filter(|name| !known(name)) {
            eprintln!("pi project inference: {EXCLUDED_PROVIDERS} names an unknown project: {name}");
        }
        Ok(())
    };
    if let Err(error) = check() {
        eprintln!("pi project inference: {EXCLUDED_PROVIDERS}: {error}");
    }
}

/// The provider that the project of this socket user must not reach. While any project has an
/// exclusion, a user without a clear project is an error: the request must not go out unmarked.
fn excluded_provider(uid: u32) -> io::Result<Option<String>> {
    let mut excluded = read_excluded_providers()?;
    if excluded.is_empty() {
        return Ok(None);
    }
    let mapping = read_projects_mapping()?;
    let project = project_of_uid(&mapping, uid).ok_or_else(|| io::Error::other("no single project for this user"))?;
    match excluded.remove(project) {
        Some(provider) if provider.trim().is_empty() => Err(io::Error::other("empty provider name")),
        provider => Ok(provider),
    }
}

fn read_project_preferences(path: &Path) -> io::Result<Value> {
    use crate::core::settings_manager::AgentProfileSettings;
    let settings = read_host_settings(path)?;
    let mut prefs = json!({});
    copy_preferences(&settings, &mut prefs);
    for key in ["enabledModels", "disabledExtensions"] {
        if let Some(values) = settings.get(key) {
            prefs[key] = json!(serde_json::from_value::<Vec<String>>(values.clone())?);
        }
    }
    if let Some(profiles) = settings.get("agents").and_then(Value::as_object) {
        for (name, profile) in profiles {
            let profile: AgentProfileSettings = serde_json::from_value(profile.clone())?;
            prefs["agents"][name] = serde_json::to_value(profile)?;
        }
    }
    Ok(prefs)
}

const SHARED_SCALARS: &[&str] = &[
    "defaultProvider",
    "defaultModel",
    "defaultThinkingLevel",
    "defaultCodexFastMode",
    "theme",
    "transport",
    "httpIdleTimeoutMs",
    "enableInstallTelemetry",
    "steeringMode",
    "followUpMode",
    "hideThinkingBlock",
    "treeFilterMode",
    "hideToolOutput",
    "hideCoordinationMessages",
];

fn copy_preferences(settings: &Value, prefs: &mut Value) {
    for &key in SHARED_SCALARS {
        if let Some(value) = settings
            .get(key)
            .filter(|v| v.is_string() || v.is_number() || v.is_boolean())
        {
            prefs[key] = value.clone();
        }
    }
    for (section, fields) in [
        (
            "compaction",
            &["thresholdTokens", "backgroundStartTokens", "enabled"][..],
        ),
        ("retry", &["maxRetries", "baseDelayMs", "maxBackoffMs", "enabled"][..]),
        ("terminal", &["showTerminalProgress"][..]),
    ] {
        for &field in fields {
            let value = &settings[section][field];
            if value.is_number() || value.is_boolean() {
                prefs[section][field] = value.clone();
            }
        }
    }
}

fn publish(dir: &Path, name: &str, catalog: &Value) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o755))?;
    let tmp = dir.join(format!("{name}.tmp"));
    fs::write(&tmp, serde_json::to_vec(catalog)?)?;
    fs::set_permissions(&tmp, Permissions::from_mode(0o644))?;
    fs::rename(tmp, dir.join(format!("{name}.json")))
}

fn project_catalog(provider: &Value) -> io::Result<(Value, String)> {
    let base = url::Url::parse(provider["baseUrl"].as_str().unwrap_or_default()).map_err(io::Error::other)?;
    if base.scheme() != "http" || !base.username().is_empty() || base.password().is_some() {
        return Err(io::Error::other("Expected a private HTTP proxy origin"));
    }
    let models = provider["models"]
        .as_array()
        .ok_or_else(|| io::Error::other("Missing proxy models"))?
        .iter()
        .map(|entry| project_model(entry, &base))
        .collect::<io::Result<Vec<_>>>()?;
    let mut proxy = json!({"api":provider["api"],"apiKey":"project-socket","baseUrl":format!("{LOCAL}{}",base.path().trim_end_matches('/')),"models":models});
    for key in ["name", "disabledModels", "disabled"] {
        if let Some(v) = provider.get(key) {
            proxy[key] = v.clone();
        }
    }
    Ok((
        json!({"providers":{"proxy":proxy}}),
        base[url::Position::BeforeHost..url::Position::AfterPort].to_owned(),
    ))
}

fn project_model(entry: &Value, base: &url::Url) -> io::Result<Value> {
    let mut model = json!({});
    for key in [
        "id",
        "name",
        "api",
        "reasoning",
        "thinkingLevelMap",
        "input",
        "contextWindow",
        "maxTokens",
        "cost",
        "compat",
    ] {
        if let Some(v) = entry.get(key) {
            model[key] = v.clone();
        }
    }
    if let Some(url) = entry.get("baseUrl").and_then(Value::as_str) {
        let endpoint = url::Url::parse(url).map_err(io::Error::other)?;
        if endpoint.origin() != base.origin() {
            return Err(io::Error::other("Proxy model origin differs from provider"));
        }
        model["baseUrl"] = json!(format!("{LOCAL}{}", endpoint.path().trim_end_matches('/')));
    }
    Ok(model)
}

async fn serve(listener: UnixListener, authority: Arc<str>) {
    loop {
        match listener.accept().await {
            Ok((socket, _)) => {
                tokio::spawn(connection(socket, authority.clone()));
            }
            Err(error) => {
                eprintln!("pi project model listener: {error}");
                break;
            }
        }
    }
}
async fn connection(socket: UnixStream, authority: Arc<str>) {
    let uid = match socket.peer_cred() {
        Ok(peer) => peer.uid(),
        Err(error) => {
            eprintln!("pi project inference: peer user: {error}");
            return;
        }
    };
    let service = service_fn(move |request| {
        let authority = authority.clone();
        async move {
            let response = forward(request, &authority, uid).await.unwrap_or_else(|error| {
                log_inference_error("forward", error.as_ref());
                failure(StatusCode::BAD_GATEWAY)
            });
            Ok::<_, Infallible>(response)
        }
    });
    if let Err(error) = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(socket), service)
        .await
    {
        log_inference_error("downstream", &error);
    }
}

fn log_inference_error(stage: &str, error: &(dyn Error + 'static)) {
    let sources = || std::iter::successors(Some(error), |&error| error.source());
    let hyper = sources().find_map(|error| error.downcast_ref::<hyper::Error>());
    let io_kind = sources()
        .find_map(|error| error.downcast_ref::<io::Error>())
        .map(io::Error::kind);
    // Hyper 1.12 Display is a fixed category; Debug includes the arbitrary source.
    let class = match hyper {
        Some(error) => error.to_string(),
        None if io_kind.is_some() => "io".into(),
        None => "other".into(),
    };
    eprintln!("pi project inference {stage}: class={class}; io_kind={io_kind:?}");
}

fn failure(status: StatusCode) -> Reply {
    let body = Full::new(Bytes::from_static(b"Project inference unavailable"))
        .map_err(|never| match never {})
        .boxed_unsync();
    let mut response = Response::new(body);
    *response.status_mut() = status;
    response
}
async fn forward(request: Request<Incoming>, authority: &str, uid: u32) -> Result<Reply, Box<dyn Error + Send + Sync>> {
    let path = request.uri().path();
    if request.method() != Method::POST || !INFERENCE_PATHS.contains(&path) {
        return Ok(failure(StatusCode::FORBIDDEN));
    }
    let excluded = match excluded_provider(uid) {
        Ok(excluded) => excluded,
        Err(error) => {
            eprintln!("pi project inference refused: {EXCLUDED_PROVIDERS}: {error}");
            return Ok(failure(StatusCode::FORBIDDEN));
        }
    };
    let storage = AuthStorage::create(None).map_err(|e| io::Error::other(e.to_string()))?;
    let Some(key) = storage
        .get_api_key("proxy", GetApiKeyOptions::default())
        .await
        .map_err(|e| io::Error::other(e.to_string()))?
    else {
        return Ok(failure(StatusCode::SERVICE_UNAVAILABLE));
    };
    let mut outgoing = Request::post(path)
        .header("host", authority)
        .header("authorization", format!("Bearer {}", key.to_utf8_lossy()));
    if let Some(provider) = excluded {
        outgoing = outgoing.header(EXCLUDE_HEADER, provider);
    }
    for name in [
        "content-type",
        "accept",
        "user-agent",
        "anthropic-version",
        "anthropic-beta",
        "openai-beta",
    ] {
        if let Some(header) = request.headers().get(name) {
            outgoing = outgoing.header(name, header);
        }
    }
    let request = outgoing.body(request.into_body())?;
    send_upstream(request, authority).await
}

async fn send_upstream(request: Request<Incoming>, authority: &str) -> Result<Reply, Box<dyn Error + Send + Sync>> {
    let stream = TcpStream::connect(authority).await?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(async move {
        if let Err(error) = connection.await {
            log_inference_error("upstream", &error);
        }
    });
    let response = sender.send_request(request).await?;
    Ok(response.map(BodyExt::boxed_unsync))
}
