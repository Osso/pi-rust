use std::io::{self, Write};

use pi_coding_agent::core::footer_data_provider::resolve_footer_executable_name;
use pi_js_compat::js_json::encode_node_utf8;

fn main() {
    let executable_name = resolve_footer_executable_name()
        .map(|name| encode_node_utf8(&name))
        .unwrap_or_else(|| "none".to_owned());
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{executable_name}").expect("write executable-name probe result");
}
