//! File and path suggestions for `CombinedAutocompleteProvider`: directory listing, fuzzy fd search, scoring, home expansion and scoped queries.

use super::*;

impl CombinedAutocompleteProvider {
    pub(super) fn get_file_suggestions(&self, prefix: &JsString, target: CompletionTarget) -> Vec<AutocompleteItem> {
        let parsed = parse_path_prefix(prefix);
        let Some((search_dir, search_prefix)) = self.resolve_file_search(&parsed.raw_prefix) else {
            return Vec::new();
        };

        let Ok(entries) = fs::read_dir(encode_node_utf8(&search_dir)) else {
            return Vec::new();
        };
        let lower_search_prefix = search_prefix.to_lowercase();
        let mut suggestions = Vec::new();

        for entry in entries.flatten() {
            let name = pi_js_compat::node_fs::decode_node_path(&entry.file_name());
            if !name.to_lowercase().starts_with(&lower_search_prefix) {
                continue;
            }

            let is_directory = entry_is_directory(&entry);

            let relative_path = relative_completion_path(&parsed.raw_prefix, &name);
            let relative_path = to_display_path(&relative_path);
            let path_value = if is_directory {
                relative_path + "/"
            } else {
                relative_path
            };
            let path_value = Self::expand_home_for_quoted_shell_path(path_value, parsed.is_quoted_prefix, target);
            let value = build_completion_value(&path_value, parsed.is_at_prefix, parsed.is_quoted_prefix, target);
            suggestions.push(AutocompleteItem {
                value,
                label: if is_directory { name + "/" } else { name },
                description: None,
            });
        }

        suggestions.sort_by(compare_suggestions);
        suggestions
    }

    fn resolve_file_search(&self, raw_prefix: &JsString) -> Option<(JsString, JsString)> {
        let home_relative = raw_prefix.starts_with("~");
        let expanded = if home_relative {
            Self::expand_home_path(raw_prefix).ok()?
        } else {
            raw_prefix.clone()
        };
        let absolute = home_relative || expanded.starts_with("/");
        let is_root_prefix = ["", "./", "../", "~", "~/", "/"]
            .iter()
            .any(|prefix| raw_prefix == *prefix);
        let (dir, name) = if is_root_prefix || raw_prefix.ends_with("/") {
            (expanded, JsString::default())
        } else {
            (posix_dirname(&expanded), posix_basename(&expanded))
        };
        let search_dir = if absolute {
            dir
        } else {
            posix_join(&[self.base_path.clone(), dir])
        };
        Some((search_dir, name))
    }

    fn score_entry(file_path: &JsString, query: &JsString, is_directory: bool) -> i64 {
        let file_name = posix_basename(file_path).to_lowercase();
        let lower_query = query.to_lowercase();
        let mut score = if file_name == lower_query {
            100
        } else if file_name.starts_with(&lower_query) {
            80
        } else if file_name.contains(&lower_query) {
            50
        } else if file_path.to_lowercase().contains(&lower_query) {
            30
        } else {
            0
        };
        if is_directory && score > 0 {
            score += 10;
        }
        score
    }

    pub(super) async fn get_fuzzy_file_suggestions(
        &self,
        query: &JsString,
        is_quoted_prefix: bool,
        signal: Option<&AbortSignal>,
    ) -> Vec<AutocompleteItem> {
        let Some(fd_path) = &self.fd_path else {
            return Vec::new();
        };
        if signal.is_some_and(AbortSignal::aborted) {
            return Vec::new();
        }

        let scoped_query = match self.resolve_scoped_fuzzy_query(query) {
            Ok(query) => query,
            Err(_) => return Vec::new(),
        };
        let fd_base_dir = scoped_query
            .as_ref()
            .map_or(self.base_path.clone(), |scoped| scoped.base_dir.clone());
        let fd_query = scoped_query
            .as_ref()
            .map_or_else(|| query.clone(), |scoped| scoped.query.clone());
        let entries = walk_directory_with_fd(&fd_base_dir, &self.base_path, fd_path, &fd_query, 100, signal).await;
        if signal.is_some_and(AbortSignal::aborted) {
            return Vec::new();
        }

        let scored_entries = Self::rank_fuzzy_entries(entries, &fd_query);

        scored_entries
            .into_iter()
            .map(|(entry, _)| {
                let path_without_slash = if entry.is_directory {
                    entry.path.strip_suffix("/").unwrap_or_else(|| entry.path.clone())
                } else {
                    entry.path.clone()
                };
                let display_path = match &scoped_query {
                    Some(scoped) => Self::scoped_path_for_display(&scoped.display_base, &path_without_slash),
                    None => path_without_slash.clone(),
                };
                let entry_name = posix_basename(&path_without_slash);
                let completion_path = if entry.is_directory {
                    display_path.clone() + "/"
                } else {
                    display_path.clone()
                };
                let value = build_completion_value(&completion_path, true, is_quoted_prefix, CompletionTarget::Prompt);
                AutocompleteItem {
                    value,
                    label: if entry.is_directory {
                        entry_name + "/"
                    } else {
                        entry_name
                    },
                    description: Some(display_path),
                }
            })
            .collect()
    }

    fn rank_fuzzy_entries(entries: Vec<FdEntry>, fd_query: &JsString) -> Vec<(FdEntry, i64)> {
        let mut scored_entries: Vec<(FdEntry, i64)> = entries
            .into_iter()
            .map(|entry| {
                let score = if fd_query.is_empty() {
                    1
                } else {
                    Self::score_entry(&entry.path, fd_query, entry.is_directory)
                };
                (entry, score)
            })
            .filter(|(_, score)| *score > 0)
            .collect();
        scored_entries.sort_by_key(|entry| std::cmp::Reverse(entry.1));
        scored_entries.truncate(20);

        scored_entries
    }

    /// A shell does not expand a quoted `~`, so a `~/` path that must be quoted in a shell command
    /// is completed as its absolute path.
    fn expand_home_for_quoted_shell_path(path: JsString, is_quoted_prefix: bool, target: CompletionTarget) -> JsString {
        if target != CompletionTarget::ShellCommand
            || !path.starts_with("~/")
            || !completion_needs_quotes(&path, is_quoted_prefix, target)
        {
            return path;
        }
        Self::expand_home_path(&path).unwrap_or(path)
    }

    fn expand_home_path(path: &JsString) -> Result<JsString, pi_js_compat::node_error::NativeNodeError> {
        if let Some(rest) = path.strip_prefix("~/") {
            let expanded_path = posix_join(&[pi_js_compat::node_os::homedir()?, rest]);
            return Ok(if path.ends_with("/") && !expanded_path.ends_with("/") {
                expanded_path + "/"
            } else {
                expanded_path
            });
        }
        if path == "~" {
            return pi_js_compat::node_os::homedir();
        }
        Ok(path.clone())
    }

    fn resolve_scoped_fuzzy_query(
        &self,
        raw_query: &JsString,
    ) -> Result<Option<ScopedQuery>, pi_js_compat::node_error::NativeNodeError> {
        let normalized_query = to_display_path(raw_query);
        let Some(slash_index) = normalized_query.units().iter().rposition(|unit| *unit == 47) else {
            return Ok(None);
        };
        let display_base = normalized_query.slice(0, slash_index + 1);
        let query = normalized_query.slice(slash_index + 1, normalized_query.len());

        let base_dir = if display_base.starts_with("~/") {
            Self::expand_home_path(&display_base)?
        } else if display_base.starts_with("/") {
            display_base.clone()
        } else {
            posix_join(&[self.base_path.clone(), display_base.clone()])
        };

        if !Path::new(&encode_node_utf8(&base_dir)).is_dir() {
            return Ok(None);
        }
        Ok(Some(ScopedQuery {
            base_dir,
            query,
            display_base,
        }))
    }

    fn scoped_path_for_display(display_base: &JsString, relative_path: &JsString) -> JsString {
        let normalized_relative_path = to_display_path(relative_path);
        if display_base == "/" {
            return JsString::from("/") + normalized_relative_path;
        }
        to_display_path(display_base) + normalized_relative_path
    }
}

fn entry_is_directory(entry: &fs::DirEntry) -> bool {
    let Ok(file_type) = entry.file_type() else {
        return false;
    };
    file_type.is_dir() || (file_type.is_symlink() && fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_dir()))
}
