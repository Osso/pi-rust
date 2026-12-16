//! Native ports selected by the user's existing extension paths.

use std::sync::Arc;

use crate::core::extensions::ExtensionRegistry;
use crate::core::extensions::types::{ExtensionApi, HandlerError};

pub mod claude_bridge;
pub mod lt_watch;
pub mod muse;
pub mod pi_atlas;
pub mod prompt_url_widget;
pub mod redraws;
pub mod regex_replace;
pub mod sketchy;

/// Register native user ports without loading them until a user path selects them.
pub fn register(registry: &mut ExtensionRegistry) {
    claude_bridge::register(registry);
    lt_watch::register(registry);
    register_sync_factory(registry, "<native:extensions/sketchy/index.ts>", sketchy::extension);
    registry.register_hidden("<native:pi-monorepo/.pi/extensions/redraws.ts>", redraws::factory());
    register_sync_factory(
        registry,
        "<native:pi-monorepo/.pi/extensions/tps.ts>",
        crate::tps::extension,
    );
    register_sync_factory(
        registry,
        "<native:pi-monorepo/.pi/extensions/prompt-url-widget.ts>",
        prompt_url_widget::extension,
    );
    register_sync_factory(registry, "<native:@mohndoe/pi-atlas>", pi_atlas::command::extension);
    register_sync_factory(
        registry,
        "<native:regex-replace-pi-tool>",
        regex_replace::regex_replace_extension,
    );
}

/// Registers a hidden factory whose activation finishes synchronously.
fn register_sync_factory(
    registry: &mut ExtensionRegistry,
    path: &str,
    activate: fn(&ExtensionApi) -> Result<(), HandlerError>,
) {
    registry.register_hidden(
        path,
        Arc::new(move |api| {
            let result = activate(api);
            Box::pin(async move { result })
        }),
    );
}
