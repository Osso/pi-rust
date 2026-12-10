use super::*;

pub(super) fn json_string(object: &JsObject, key: &JsString) -> JsString {
    object
        .get(key)
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default()
}

/// Result of [`changelog_display_for`]: the markdown to show, and whether the
/// seen version must be recorded (fresh install or new entries).
pub(super) struct ChangelogDisplay {
    pub(super) markdown: Option<JsString>,
    pub(super) update_version: bool,
}

pub(super) fn changelog_display_for(
    last_version: Option<&JsString>,
    changelog_path: &std::path::Path,
) -> ChangelogDisplay {
    let entries = crate::utils::changelog::parse_changelog(&changelog_path.display().to_string());
    let Some(last_version) = last_version.filter(|version| !version.is_empty()) else {
        return ChangelogDisplay {
            markdown: None,
            update_version: true,
        };
    };
    let Some(new_entries) = crate::utils::changelog::get_new_entries(&entries, last_version) else {
        return ChangelogDisplay {
            markdown: None,
            update_version: true,
        };
    };
    if new_entries.is_empty() {
        return ChangelogDisplay {
            markdown: None,
            update_version: false,
        };
    }
    let markdown = new_entries
        .iter()
        .map(|entry| {
            let entry_version = format!("{}.{}.{}", entry.major, entry.minor, entry.patch);
            crate::utils::changelog::normalize_changelog_links_for_entry(&entry.content, &entry_version)
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    ChangelogDisplay {
        markdown: Some((markdown).into()),
        update_version: true,
    }
}
