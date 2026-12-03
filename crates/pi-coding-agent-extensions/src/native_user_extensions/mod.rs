//! Native ports selected by the user's existing extension paths.

use std::sync::Arc;

use crate::core::extensions::ExtensionRegistry;

pub mod claude_bridge;
pub mod lt_watch;
pub mod pi_atlas;
pub mod prompt_url_widget;
pub mod redraws;
pub mod regex_replace;
pub mod sketchy;

/// Register native user ports without loading them until a user path selects them.
pub fn register(registry: &mut ExtensionRegistry) {
    claude_bridge::register(registry);
    lt_watch::register(registry);
    registry.register_hidden(
        "<native:extensions/sketchy/index.ts>",
        Arc::new(|api| {
            let result = sketchy::extension(api);
            Box::pin(async move { result })
        }),
    );
    registry.register_hidden("<native:pi-monorepo/.pi/extensions/redraws.ts>", redraws::factory());
    registry.register_hidden(
        "<native:pi-monorepo/.pi/extensions/tps.ts>",
        Arc::new(|api| {
            let result = crate::tps::extension(api);
            Box::pin(async move { result })
        }),
    );
    registry.register_hidden(
        "<native:pi-monorepo/.pi/extensions/prompt-url-widget.ts>",
        Arc::new(|api| {
            let result = prompt_url_widget::extension(api);
            Box::pin(async move { result })
        }),
    );
    registry.register_hidden(
        "<native:@mohndoe/pi-atlas>",
        Arc::new(|api| {
            let result = pi_atlas::command::extension(api);
            Box::pin(async move { result })
        }),
    );
    registry.register_hidden(
        "<native:regex-replace-pi-tool>",
        Arc::new(|pi| {
            let result = regex_replace::regex_replace_extension(pi);
            Box::pin(async move { result })
        }),
    );
}
