use std::sync::{Arc, Weak};

use pi_js_compat::{js_format, js_json::JsString};

use super::pull_request::{PullRequest, PullRequestState};
use super::pull_request_status::{GithubCliPullRequestReader, PullRequestStatus};
use crate::core::extensions::types::{ExtensionContext, HandlerError};
use crate::core::footer_data_provider::{BranchChangeSubscription, ExtensionStatus, FooterDataProvider};

pub(super) const PULL_REQUEST_STATUS_KEY: &str = "pull-request";

pub(super) fn format_pull_request_status(pull_request: &PullRequest) -> JsString {
    let state = match pull_request.state {
        PullRequestState::Open => "open",
        PullRequestState::Closed => "closed",
        PullRequestState::Merged => "merged",
    };
    let checks = pull_request.checks;
    js_format!(
        "{} {} ✓ {} ○ {} ✗ {}",
        pull_request.url,
        state,
        checks.passed,
        checks.running,
        checks.failed
    )
}

pub(super) fn branch_can_have_pull_request(branch: &JsString) -> bool {
    branch != "detached"
}

/// Owns the RPC branch watcher and periodic PR status refresh for one session.
pub(super) struct PullRequestRpcStatus {
    status: Arc<PullRequestStatus>,
    subscription: Option<BranchChangeSubscription>,
    footer_data: FooterDataProvider,
}

impl Drop for PullRequestRpcStatus {
    fn drop(&mut self) {
        self.status.dispose();
        drop(self.subscription.take());
        self.footer_data.dispose();
    }
}

pub(super) fn start_pull_request_rpc_status(ctx: &ExtensionContext) -> Result<PullRequestRpcStatus, HandlerError> {
    let cwd = ctx.cwd()?;
    let ui = ctx.ui()?;
    let footer_data = FooterDataProvider::new(cwd.clone());
    let branch_data = footer_data.clone();
    let status = Arc::new_cyclic(move |weak: &Weak<PullRequestStatus>| {
        let weak = weak.clone();
        let branch = Arc::new(move || branch_data.get_git_branch().filter(branch_can_have_pull_request));
        let publish = Arc::new(move || {
            if let Some(status) = weak.upgrade() {
                let text = status
                    .get()
                    .as_ref()
                    .map(format_pull_request_status)
                    .map(ExtensionStatus::Text);
                ui.set_status(&PULL_REQUEST_STATUS_KEY.into(), text)
                    .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
            }
        });
        PullRequestStatus::new(cwd, branch, publish, Arc::new(GithubCliPullRequestReader::default()))
    });
    let branch_status = Arc::clone(&status);
    let subscription = footer_data.on_branch_change(move || {
        branch_status.branch_changed();
        Ok(())
    });
    status.start();
    Ok(PullRequestRpcStatus {
        status,
        subscription: Some(subscription),
        footer_data,
    })
}
