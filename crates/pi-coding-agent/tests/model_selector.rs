use pi_coding_agent::{
    core::{auth_storage::AuthStorage, model_registry::ModelRegistry},
    modes::interactive::{
        components::model_selector::{ModelSelectorComponent, ModelSelectorUi},
        theme::{ColorMode, ColorValue, REQUIRED_COLORS, Theme, set_theme_instance},
    },
};
use pi_tui::Component;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};
struct Ui(Cell<usize>);
impl ModelSelectorUi for Ui {
    fn request_render(&self) {
        self.0.set(self.0.get() + 1);
    }
}
fn install_theme() -> Arc<Theme> {
    let colors: Vec<_> = REQUIRED_COLORS
        .iter()
        .map(|key| ((*key).into(), ColorValue::Index(0.0)))
        .collect();
    let theme = Arc::new(Theme::new(&colors, &[], ColorMode::Color256, None, None).unwrap());
    set_theme_instance(theme.clone());
    theme
}
fn catalog(name: &str, count: usize) -> String {
    let models:Vec<_>=(0..count).map(|index|json!({"id":format!("model-{index:02}"),"name":format!("{name} {index}"),"reasoning":false,"input":["text"],"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":4096,"maxTokens":1024})).collect();
    serde_json::to_string(&json!({"providers":{"zeta":{"baseUrl":"https://example.test/v1","api":"openai-completions","apiKey":"fixture","models":models},"alpha":{"baseUrl":"https://example.test/v1","api":"openai-completions","apiKey":"fixture","models":[{"id":"first","name":"Alpha refreshed"}]}}})).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn model_selector_appends_to_prefilled_query_and_selects_match() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("models.json");
            std::fs::write(&path, catalog("Fixture", 3)).unwrap();
            let registry = ModelRegistry::create(
                AuthStorage::in_memory([] as [(&str, Value); 0]),
                Some(path.to_str().unwrap().into()),
            )
            .unwrap();
            let current = registry.find("zeta", "model-01");
            assert!(current.is_some());
            let ui = Rc::new(Ui(Cell::new(0)));
            let selected = Rc::new(RefCell::new(Vec::new()));
            let recorded = selected.clone();
            install_theme();
            let selector = ModelSelectorComponent::new(
                ui.clone(),
                current,
                registry,
                vec![],
                Rc::new(move |model| recorded.borrow_mut().push(model.id.clone())),
                Rc::new(|| {}),
                Some(&"model-0".into()),
            );
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            assert_eq!(ui.0.get(), 1, "model list must finish loading");

            selector.borrow_mut().handle_input(&"2".into());
            assert_eq!(selector.borrow().get_search_input().borrow().get_value(), "model-02");
            assert!(selected.borrow().is_empty());
            selector.borrow_mut().handle_input(&"\r".into());
            assert_eq!(*selected.borrow(), ["model-02"]);
        })
        .await;
}
