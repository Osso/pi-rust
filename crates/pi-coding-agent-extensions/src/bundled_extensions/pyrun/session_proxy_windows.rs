//! Windows has no named Pyrun session proxy: the proxy serves its Python contexts over a
//! private Unix socket. A named session of a persisted Pi session and the proxy process mode
//! fail explicitly; unnamed and unpersisted evaluations use their own runner.

use std::path::PathBuf;

use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::JsString;
use serde::Serialize;

use crate::core::extensions::types::BoxFuture;
use crate::core::runtime_process::ProcessIdentity;

use super::runner::{
    CanonicalPyrunEvalParams, CanonicalPyrunEvalResult, PyrunEvaluationTarget, PyrunPiRequestHandler,
    PyrunProgressCallback, PyrunRunnerOptions,
};

pub const PYRUN_SESSION_PROXY_MODE: &str = "--internal-pyrun-session-proxy";
const UNSUPPORTED: &str = "Named Pyrun sessions are not supported on Windows: the session proxy needs a Unix socket";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PyrunSessionProxyTarget {
    pub runner_options: PyrunRunnerOptions,
    pub session_path: JsString,
}

/// A client for a proxy that cannot exist on Windows: every evaluation fails.
#[derive(Clone)]
pub struct PyrunSessionClient;

impl PyrunSessionClient {
    pub fn new(_socket_path: PathBuf, _owner: ProcessIdentity, _cwd: JsString, _pi_session_id: JsString) -> Self {
        Self
    }

    pub async fn evaluate(
        &self,
        _params: CanonicalPyrunEvalParams,
        _on_progress: Option<PyrunProgressCallback>,
        _signal: Option<AbortSignal>,
        _on_pi_request: Option<PyrunPiRequestHandler>,
    ) -> Result<CanonicalPyrunEvalResult, JsString> {
        Err(UNSUPPORTED.into())
    }
}

impl PyrunEvaluationTarget for PyrunSessionClient {
    fn evaluate<'a>(
        &'a self,
        params: CanonicalPyrunEvalParams,
        on_progress: Option<PyrunProgressCallback>,
        signal: Option<AbortSignal>,
        on_pi_request: Option<PyrunPiRequestHandler>,
    ) -> BoxFuture<'a, Result<CanonicalPyrunEvalResult, JsString>> {
        Box::pin(PyrunSessionClient::evaluate(
            self,
            params,
            on_progress,
            signal,
            on_pi_request,
        ))
    }
}

pub fn run_pyrun_session_proxy() -> Result<(), JsString> {
    Err(UNSUPPORTED.into())
}

pub async fn run_pyrun_session_proxy_async() -> Result<(), JsString> {
    Err(UNSUPPORTED.into())
}

/// Without a proxy there is no Python to stop.
pub async fn release_pyrun_session(
    _target: &PyrunSessionProxyTarget,
    _pi_session_id: &JsString,
) -> Result<(), JsString> {
    Ok(())
}

pub async fn ensure_pyrun_session_proxy(_target: PyrunSessionProxyTarget) -> Result<PathBuf, JsString> {
    Err(UNSUPPORTED.into())
}

pub async fn ensure_pyrun_session_proxy_with_executable(
    _target: PyrunSessionProxyTarget,
    _executable: PathBuf,
) -> Result<PathBuf, JsString> {
    Err(UNSUPPORTED.into())
}
