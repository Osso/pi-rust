use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_tui::terminal_image::hyperlink;

use crate::modes::interactive::theme::{Theme, ThemeColor};

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullRequestChecks {
    pub passed: u64,
    pub running: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub number: u64,
    pub url: JsString,
    pub state: PullRequestState,
    pub checks: PullRequestChecks,
}

fn safe_integer(value: Option<&JsValue>) -> Option<u64> {
    let number = value?.as_f64()?;
    if number.is_finite() && number.fract() == 0.0 && (0.0..=MAX_SAFE_INTEGER).contains(&number) {
        Some(number as u64)
    } else {
        None
    }
}

fn repository_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
}

fn pull_request_number_from_url(url: &str) -> Option<f64> {
    let parts: Vec<_> = url.split('/').collect();
    let [scheme, authority, host, owner, repository, resource, digits] = parts.as_slice() else {
        return None;
    };
    if !scheme.eq_ignore_ascii_case("https:") {
        return None;
    }
    if !authority.is_empty() {
        return None;
    }
    if !host.eq_ignore_ascii_case("github.com") {
        return None;
    }
    if !repository_segment(owner) {
        return None;
    }
    if !repository_segment(repository) {
        return None;
    }
    if !resource.eq_ignore_ascii_case("pull") {
        return None;
    }
    parse_pull_request_number_segment(digits)
}

fn parse_pull_request_number_segment(digits: &str) -> Option<f64> {
    let starts_with_nonzero_digit = digits
        .as_bytes()
        .first()
        .is_some_and(|first| (b'1'..=b'9').contains(first));
    if !starts_with_nonzero_digit {
        return None;
    }
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn parse_state(value: Option<&JsValue>) -> Option<PullRequestState> {
    match value?.as_string()?.to_utf8().ok()?.as_str() {
        "open" => Some(PullRequestState::Open),
        "closed" => Some(PullRequestState::Closed),
        "merged" => Some(PullRequestState::Merged),
        _ => None,
    }
}

fn parse_checks(value: Option<&JsValue>) -> Option<PullRequestChecks> {
    Some(PullRequestChecks {
        passed: safe_integer(value?.get("passed"))?,
        running: safe_integer(value?.get("running"))?,
        failed: safe_integer(value?.get("failed"))?,
    })
}

pub fn parse_pull_request(value: &JsValue) -> Option<PullRequest> {
    let number = safe_integer(value.get("number")).filter(|number| *number > 0)?;
    let url = value.get("url")?.as_string()?.clone();
    let url_number = pull_request_number_from_url(&url.to_utf8().ok()?)?;
    if url_number != number as f64 {
        return None;
    }
    Some(PullRequest {
        number,
        url,
        state: parse_state(value.get("state"))?,
        checks: parse_checks(value.get("checks"))?,
    })
}

fn state_color(state: PullRequestState) -> ThemeColor {
    match state {
        PullRequestState::Open => ThemeColor::Success,
        PullRequestState::Merged => ThemeColor::Accent,
        PullRequestState::Closed => ThemeColor::Error,
    }
}

pub fn format_pull_request(pull_request: &PullRequest, theme: &Theme) -> JsString {
    let label = JsString::from(format!("#{}", pull_request.number));
    let linked_number = theme.fg(
        state_color(pull_request.state),
        hyperlink(label, pull_request.url.clone()),
    );
    let checks = [
        (pull_request.checks.passed, "✓", ThemeColor::Success),
        (pull_request.checks.running, "○", ThemeColor::Warning),
        (pull_request.checks.failed, "✗", ThemeColor::Error),
    ]
    .into_iter()
    .filter(|(count, _, _)| *count > 0)
    .map(|(count, glyph, color)| theme.fg(color, js_format!("{} {}", glyph, count)));
    JsString::join(std::iter::once(linked_number).chain(checks), " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::js_json::parse_lossless;

    #[test]
    fn parses_only_safe_counts_and_matching_github_pull_urls() {
        let pull_request = parse_pull_request(
            &parse_lossless(
                r#"{"number":41208,"url":"https://github.com/earendil-works/pi/pull/41208","state":"open","checks":{"passed":4,"running":1,"failed":0}}"#,
            )
            .expect("fixture JSON"),
        )
        .expect("valid pull request");
        assert_eq!(pull_request.number, 41_208);
        assert_eq!(pull_request.state, PullRequestState::Open);
        assert_eq!(
            pull_request.checks,
            PullRequestChecks {
                passed: 4,
                running: 1,
                failed: 0
            }
        );
    }

    #[test]
    fn rejects_mismatched_urls_states_and_invalid_check_counts() {
        let invalid = [
            r#"{"number":1,"url":"https://github.com.evil.test/a/b/pull/1","state":"open","checks":{"passed":1,"running":0,"failed":0}}"#,
            r#"{"number":2,"url":"https://github.com/a/b/pull/1","state":"open","checks":{"passed":1,"running":0,"failed":0}}"#,
            r#"{"number":1,"url":"https://github.com/a/b/pull/1","state":"draft","checks":{"passed":1,"running":0,"failed":0}}"#,
            r#"{"number":1,"url":"https://github.com/a/b/pull/1","state":"open","checks":{"passed":-1,"running":0,"failed":0}}"#,
            r#"{"number":1,"url":"https://github.com/a/b/pull/1","state":"open","checks":{"passed":1.5,"running":0,"failed":0}}"#,
            r#"{"number":9007199254740992,"url":"https://github.com/a/b/pull/9007199254740992","state":"open","checks":{"passed":1,"running":0,"failed":0}}"#,
        ];
        for input in invalid {
            let value = parse_lossless(input).expect("fixture JSON");
            assert!(parse_pull_request(&value).is_none(), "{input}");
        }
    }

    #[test]
    fn accepts_github_url_segments_without_treating_lookalike_paths_as_github() {
        let value = parse_lossless(
            r#"{"number":12,"url":"HTTPS://GITHUB.COM/owner-name/repo.name/pull/12","state":"merged","checks":{"passed":0,"running":0,"failed":0}}"#,
        )
        .expect("fixture JSON");
        let pull_request = parse_pull_request(&value).expect("case-insensitive URL pattern");
        assert_eq!(pull_request.state, PullRequestState::Merged);

        let lookalike = parse_lossless(
            r#"{"number":12,"url":"https://github.com/owner/repo/pull/12/extra","state":"open","checks":{"passed":0,"running":0,"failed":0}}"#,
        )
        .expect("fixture JSON");
        assert!(parse_pull_request(&lookalike).is_none());
    }
}
