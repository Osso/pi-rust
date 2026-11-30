use std::process::Stdio;

use pi_js_compat::js_json::{JsString, encode_node_utf8};

use crate::utils::pi_user_agent::node_platform_name;

/// Select the platform browser launcher without invoking a shell.
pub fn browser_command(platform: &str, target: &str) -> (String, Vec<String>) {
    match platform {
        "darwin" => ("open".to_owned(), vec![target.to_owned()]),
        "win32" => (
            "rundll32".to_owned(),
            vec!["url.dll,FileProtocolHandler".to_owned(), target.to_owned()],
        ),
        _ => ("xdg-open".to_owned(), vec![target.to_owned()]),
    }
}

/// Open a URL or file in the platform browser/default handler.
///
/// Browser launch is best effort: launcher failures are ignored. The target is
/// Node UTF-8 encoded at the spawn argv boundary.
pub fn open_browser(target: &JsString) {
    let target = encode_node_utf8(target);
    let (program, arguments) = browser_command(node_platform_name(std::env::consts::OS), &target);
    launch_browser_command(&program, &arguments);
}

/// Spawn a detached launcher with ignored stdio (frozen `detached: true` + `unref()`): its own
/// process group, so a terminal hangup does not stop it, and reaped in the background.
pub fn launch_browser_command(program: &str, arguments: &[String]) {
    let mut command = pi_js_compat::node_child_process::node_command(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    pi_js_compat::node_child_process::set_node_detached(&mut command);
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}
