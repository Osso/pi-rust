#[path = "support/required_fd.rs"]
mod required_fd;

use pi_js_compat::js_json::JsString;
use std::fs;
use std::path::Path;

use pi_tui::autocomplete::{
    AutocompleteItem, CombinedAutocompleteProvider, CommandEntry, SlashCommand, SuggestionsOptions,
};
use tempfile::TempDir;

fn find_fd() -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join("fd");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

fn setup_folder(base: &Path, dirs: &[&str], files: &[(&str, &str)]) {
    for directory in dirs {
        fs::create_dir_all(base.join(directory)).expect("create fixture directory");
    }
    for (file, contents) in files {
        let path = base.join(file);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture parent");
        }
        fs::write(path, contents).expect("write fixture file");
    }
}

fn item(value: &str) -> AutocompleteItem {
    AutocompleteItem::new(value, value)
}

fn command(name: &str) -> SlashCommand {
    SlashCommand::new(name)
}

fn provider(commands: Vec<CommandEntry>, base_path: &str, fd_path: Option<String>) -> CombinedAutocompleteProvider {
    CombinedAutocompleteProvider::new(commands, base_path, fd_path.map(Into::into))
}

async fn suggestions(
    provider: &CombinedAutocompleteProvider,
    lines: &[&str],
    cursor_line: usize,
    cursor_col: usize,
    force: bool,
) -> Option<pi_tui::autocomplete::AutocompleteSuggestions> {
    let lines: Vec<JsString> = lines.iter().map(|line| JsString::from(*line)).collect();
    provider
        .get_suggestions(
            &lines,
            cursor_line,
            cursor_col,
            SuggestionsOptions { signal: None, force },
        )
        .await
}

fn futures_lite_block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(future)
}

#[path = "autocomplete/part_1.rs"]
mod part_1;

#[path = "autocomplete/part_2.rs"]
mod part_2;
