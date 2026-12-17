//! Resource loader for callers that do not perform discovery.

use super::*;

/// Empty loader used by tests and callers without resource discovery.
#[derive(Default)]
pub struct StaticResourceLoader {
    pub extensions: Option<LoadExtensionsResult>,
    pub skills: LoadedSkills,
    pub prompts: LoadedPrompts,
    pub themes: LoadedThemes,
    pub agents_files: LoadedAgentsFiles,
    /// Context files for other cwds; a cwd without an entry gets `agents_files`.
    pub agents_files_by_cwd: std::collections::HashMap<JsString, LoadedAgentsFiles>,
    pub rules_files: LoadedRulesFiles,
    pub rules_content: Option<JsString>,
    pub system_prompt: Option<JsString>,
    pub append_system_prompt: Vec<JsString>,
}

impl StaticResourceLoader {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
}

impl ResourceLoader for StaticResourceLoader {
    fn get_extensions(&self) -> LoadExtensionsResult {
        self.extensions.clone().unwrap_or_else(|| LoadExtensionsResult {
            extensions: Vec::new(),
            errors: Vec::new(),
            runtime: create_extension_runtime(),
        })
    }

    fn get_skills(&self) -> LoadedSkills {
        self.skills.clone()
    }

    fn get_prompts(&self) -> LoadedPrompts {
        self.prompts.clone()
    }

    fn get_themes(&self) -> LoadedThemes {
        self.themes.clone()
    }

    fn get_agents_files(&self) -> LoadedAgentsFiles {
        self.agents_files.clone()
    }

    fn get_agents_files_for_cwd(&self, cwd: &JsString) -> Result<LoadedAgentsFiles, JsString> {
        Ok(self.agents_files_by_cwd.get(cwd).unwrap_or(&self.agents_files).clone())
    }

    fn get_rules_files(&self) -> LoadedRulesFiles {
        self.rules_files.clone()
    }

    fn get_rules_content(&self) -> Option<JsString> {
        self.rules_content.clone()
    }

    fn get_system_prompt(&self) -> Option<JsString> {
        self.system_prompt.clone()
    }

    fn get_append_system_prompt(&self) -> Vec<JsString> {
        self.append_system_prompt.clone()
    }

    fn extend_resources(&self, _paths: ResourceExtensionPaths) -> Result<(), JsString> {
        Ok(())
    }

    fn reload(&self) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }

    fn reload_with_options(
        &self,
        _resolve_project_trust: Option<ResolveProjectTrust>,
    ) -> BoxFuture<'_, Result<(), JsString>> {
        Box::pin(async { Ok(()) })
    }
}
