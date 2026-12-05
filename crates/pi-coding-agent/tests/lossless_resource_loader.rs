use pi_coding_agent::core::resource_loader::{
    ResourceLoader, StaticResourceLoader, inline_extension_name, resolve_prompt_input,
};
use pi_js_compat::js_json::JsString;

#[tokio::test]
async fn unreadable_theme_directory_reports_the_node_scandir_error() {
    use pi_coding_agent::core::resource_loader::{DefaultResourceLoader, DefaultResourceLoaderOptions};
    use pi_coding_agent::core::settings_manager::SettingsManager;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{Arc, Mutex};
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("shared-themes");
    std::fs::create_dir(&directory).unwrap();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o300)).unwrap();
    if std::fs::read_dir(&directory).is_ok() {
        return; // Running with CAP_DAC_OVERRIDE; the directory stays listable.
    }
    let loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: root.path().to_str().unwrap().into(),
        agent_dir: root.path().to_str().unwrap().into(),
        settings_manager: Some(Arc::new(Mutex::new(SettingsManager::in_memory(
            Default::default(),
            Default::default(),
        )))),
        no_extensions: true,
        no_skills: true,
        no_prompt_templates: true,
        no_themes: true,
        no_context_files: true,
        additional_theme_paths: vec![directory.to_str().unwrap().into()],
        ..Default::default()
    })
    .unwrap();
    loader.reload().await.unwrap();
    let diagnostics = loader.get_themes().diagnostics;
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();

    assert_eq!(diagnostics.len(), 1);
    assert_eq!(
        diagnostics[0].message,
        format!("EACCES: permission denied, scandir '{}'", directory.display())
    );
}

#[test]
fn extension_resources_propagate_invalid_path_errors() {
    use pi_coding_agent::core::package_manager::{MetadataOrigin, PathMetadata, SourceScope};
    use pi_coding_agent::core::resource_loader::{
        DefaultResourceLoader, DefaultResourceLoaderOptions, ExtendedResourcePath, ResourceExtensionPaths,
    };
    let temp = tempfile::tempdir().unwrap();
    let root = JsString::from(temp.path().to_str().unwrap());
    let loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: root.clone(),
        agent_dir: root,
        ..Default::default()
    })
    .unwrap();
    let result = loader.extend_resources(ResourceExtensionPaths {
        skill_paths: vec![ExtendedResourcePath {
            path: "file://remote/skills".into(),
            metadata: PathMetadata {
                source: "extension".into(),
                scope: SourceScope::Temporary,
                origin: MetadataOrigin::TopLevel,
                base_dir: None,
            },
        }],
        ..Default::default()
    });
    assert!(result.is_err());
}

#[test]
fn literal_prompts_and_inline_names_keep_unpaired_units() {
    let raw = JsString::from_utf16(vec![0xd800, 0xdc00, 0xd800]);
    assert_eq!(resolve_prompt_input(Some(&raw), "system prompt"), Some(raw.clone()));
    let inline = JsString::from("<first-party:") + &raw + ">";
    assert_eq!(inline_extension_name(&inline), Some(raw.clone()));
    let loader = StaticResourceLoader {
        system_prompt: Some(raw.clone()),
        append_system_prompt: vec![raw.clone()],
        ..Default::default()
    };
    assert_eq!(loader.get_system_prompt(), Some(raw.clone()));
    assert_eq!(loader.get_append_system_prompt(), vec![raw]);
}
