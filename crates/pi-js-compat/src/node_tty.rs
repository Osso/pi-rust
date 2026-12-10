//! Node `tty.getColorDepth` and the console's automatic color decision
//! (`internal/tty.js`, `internal/util/colors.js` `shouldColorize`, Node v26.11.1).
//!
//! Recorded gaps: the win32 OS-release branch; the one-time `process.emitWarning`
//! when `FORCE_COLOR` overrides `NO_COLOR`/`NODE_DISABLE_COLORS` (Node runtime
//! warning text with the process ID); inherited `Object.prototype` names as `TERM`.

use std::io::IsTerminal;

const COLORS_2: u8 = 1;
const COLORS_16: u8 = 4;
const COLORS_256: u8 = 8;
const COLORS_16M: u8 = 24;

const TERM_ENVS: [(&str, u8); 17] = [
    ("eterm", COLORS_16),
    ("cons25", COLORS_16),
    ("console", COLORS_16),
    ("cygwin", COLORS_16),
    ("dtterm", COLORS_16),
    ("gnome", COLORS_16),
    ("hurd", COLORS_16),
    ("jfbterm", COLORS_16),
    ("konsole", COLORS_16),
    ("kterm", COLORS_16),
    ("mlterm", COLORS_16),
    ("mosh", COLORS_16M),
    ("putty", COLORS_16),
    ("st", COLORS_16),
    ("rxvt-unicode-24bit", COLORS_16M),
    ("terminator", COLORS_16M),
    ("xterm-kitty", COLORS_16M),
];

const CI_ENVS: [(&str, u8); 8] = [
    ("APPVEYOR", COLORS_256),
    ("BUILDKITE", COLORS_256),
    ("CIRCLECI", COLORS_16M),
    ("DRONE", COLORS_256),
    ("GITEA_ACTIONS", COLORS_16M),
    ("GITHUB_ACTIONS", COLORS_16M),
    ("GITLAB_CI", COLORS_256),
    ("TRAVIS", COLORS_256),
];

/// Environment lookup: `None` when the variable is absent.
pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Node `process.env` lookup for the current process.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// Node `tty.WriteStream.prototype.getColorDepth(env)`: 1, 4, 8 or 24 bits.
pub fn color_depth(env: EnvLookup) -> u8 {
    if let Some(force) = env("FORCE_COLOR") {
        return match force.as_str() {
            "" | "1" | "true" => COLORS_16,
            "2" => COLORS_256,
            "3" => COLORS_16M,
            _ => COLORS_2,
        };
    }
    let non_empty = |name| env(name).is_some_and(|value| !value.is_empty());
    let term = env("TERM");
    if non_empty("NODE_DISABLE_COLORS") || non_empty("NO_COLOR") || term.as_deref() == Some("dumb") {
        return COLORS_2;
    }
    if non_empty("TMUX") {
        return COLORS_16M;
    }
    ci_color_depth(env)
        .or_else(|| terminal_program_depth(env))
        .unwrap_or_else(|| terminal_env_depth(env, term))
}

fn ci_color_depth(env: EnvLookup) -> Option<u8> {
    if env("TF_BUILD").is_some() && env("AGENT_NAME").is_some() {
        return Some(COLORS_16);
    }
    if env("CI").is_some() {
        let depth = CI_ENVS
            .iter()
            .find(|(name, _)| env(name).is_some())
            .map(|(_, depth)| *depth);
        return Some(depth.unwrap_or_else(|| {
            if env("CI_NAME").as_deref() == Some("codeship") {
                COLORS_256
            } else {
                COLORS_2
            }
        }));
    }
    env("TEAMCITY_VERSION").map(|version| {
        if is_supported_teamcity_version(&version) {
            COLORS_16
        } else {
            COLORS_2
        }
    })
}

fn terminal_env_depth(env: EnvLookup, term: Option<String>) -> u8 {
    let colorterm = env("COLORTERM");
    if matches!(colorterm.as_deref(), Some("truecolor" | "24bit")) {
        return COLORS_16M;
    }
    if let Some(depth) = term.filter(|term| !term.is_empty()).and_then(|term| term_depth(&term)) {
        return depth;
    }
    if colorterm.is_some_and(|value| !value.is_empty()) {
        return COLORS_16;
    }
    COLORS_2
}

/// Node `shouldColorize(stream)`: `FORCE_COLOR` decides regardless of the stream;
/// otherwise the stream must be a TTY with more than two colors.
pub fn should_colorize(stream_is_tty: bool, env: EnvLookup) -> bool {
    if env("FORCE_COLOR").is_some() {
        return color_depth(env) > 2;
    }
    stream_is_tty && color_depth(env) > 2
}

/// `console.log` inspect colors for this process's stdout.
pub fn stdout_should_colorize() -> bool {
    should_colorize(std::io::stdout().is_terminal(), &process_env)
}

/// `/^(9\.(0*[1-9]\d*)\.|\d{2,}\.)/`
fn is_supported_teamcity_version(version: &str) -> bool {
    let leading = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let major = leading(version);
    if major >= 2 {
        return version.as_bytes().get(major) == Some(&b'.');
    }
    let Some(minor) = version.strip_prefix("9.") else {
        return false;
    };
    let digits = leading(minor);
    digits > 0 && minor[..digits].bytes().any(|digit| digit != b'0') && minor.as_bytes().get(digits) == Some(&b'.')
}

fn terminal_program_depth(env: EnvLookup) -> Option<u8> {
    match env("TERM_PROGRAM")?.as_str() {
        "iTerm.app" => Some(match env("TERM_PROGRAM_VERSION") {
            Some(version) if !version.is_empty() && !is_old_iterm_version(&version) => COLORS_16M,
            _ => COLORS_256,
        }),
        "HyperTerm" | "MacTerm" => Some(COLORS_16M),
        "Apple_Terminal" => Some(COLORS_256),
        _ => None,
    }
}

/// `/^[0-2]\./`
fn is_old_iterm_version(version: &str) -> bool {
    matches!(version.as_bytes(), [b'0'..=b'2', b'.', ..])
}

fn term_depth(term: &str) -> Option<u8> {
    if term.contains("truecolor") {
        return Some(COLORS_16M);
    }
    if term.starts_with("xterm-256") {
        return Some(COLORS_256);
    }
    let lower = term.to_lowercase();
    if let Some((_, depth)) = TERM_ENVS.iter().find(|(name, _)| *name == lower) {
        return Some(*depth);
    }
    is_sixteen_color_term(&lower).then_some(COLORS_16)
}

/// `TERM_ENVS_REG_EXP` on the lowercased `TERM`.
fn is_sixteen_color_term(term: &str) -> bool {
    ["ansi", "color", "linux", "direct"]
        .iter()
        .any(|part| term.contains(part))
        || ["rxvt", "screen", "xterm", "vt100", "vt220"]
            .iter()
            .any(|prefix| term.starts_with(prefix))
        || is_con_geometry_term(term)
}

/// `/^con[0-9]*x[0-9]/`
fn is_con_geometry_term(term: &str) -> bool {
    let Some(rest) = term.strip_prefix("con") else {
        return false;
    };
    let rest = rest.trim_start_matches(|character: char| character.is_ascii_digit());
    matches!(rest.as_bytes(), [b'x', b'0'..=b'9', ..])
}
