use super::*;
use crate::utils::image_convert::{ConvertedImage, convert_to_png};
use pi_tui::{Image, ImageOptions, ImageProtocol, ImageTheme, get_capabilities};

fn image_blocks(content: &[TextOrImageContent]) -> Vec<&pi_ai::types::ImageContent> {
    content
        .iter()
        .filter_map(|item| match item {
            TextOrImageContent::Image(image) => Some(image),
            TextOrImageContent::Text(_) => None,
        })
        .collect()
}

pub(super) struct CachedConvertedImage {
    source_data: std::sync::Arc<str>,
    source_mime_type: String,
    converted: ConvertedImage,
}

impl ToolExecutionComponent {
    pub(super) fn maybe_convert_images_for_kitty(&self) {
        if get_capabilities().images != Some(ImageProtocol::Kitty) {
            return;
        }
        let Some(result) = &self.result else {
            return;
        };
        let images = image_blocks(&result.content)
            .into_iter()
            .map(|image| (image.data.clone(), image.mime_type.clone()))
            .collect::<Vec<_>>();
        for (index, (source_data, source_mime_type)) in images.into_iter().enumerate() {
            if source_data.is_empty() || source_mime_type.is_empty() || source_mime_type == "image/png" {
                continue;
            }
            let cache_matches_source = self
                .converted_images
                .get(&index)
                .is_some_and(|cached| cached.source_data == source_data && cached.source_mime_type == source_mime_type);
            if cache_matches_source {
                continue;
            }
            self.spawn_image_conversion(index, source_data, source_mime_type);
        }
    }

    fn spawn_image_conversion(&self, index: usize, source_data: std::sync::Arc<str>, source_mime_type: String) {
        let component = self
            .self_weak
            .upgrade()
            .expect("tool row was initialized by its constructor");
        tokio::task::spawn_local(async move {
            // The source awaits Photon before decoding, even when its module is cached.
            tokio::task::yield_now().await;
            let Some(converted) = convert_to_png(&source_data, &source_mime_type) else {
                return;
            };
            let still_current = {
                let component = component.borrow();
                component.result.as_ref().is_some_and(|result| {
                    image_blocks(&result.content)
                        .get(index)
                        .is_some_and(|image| image.data == source_data && image.mime_type == source_mime_type)
                })
            };
            if !still_current {
                return;
            }
            let request_render = {
                let mut component = component.borrow_mut();
                component.converted_images.insert(
                    index,
                    CachedConvertedImage {
                        source_data,
                        source_mime_type,
                        converted,
                    },
                );
                component.update_display();
                component.request_render.clone()
            };
            request_render();
        });
    }

    pub(super) fn refresh_image_children(&mut self) {
        for image in std::mem::take(&mut self.image_components) {
            self.container.remove_child(&image);
        }
        for spacer in std::mem::take(&mut self.image_spacers) {
            self.container.remove_child(&spacer);
        }

        let Some(result) = &self.result else {
            return;
        };
        if self.hide_output {
            return;
        }
        let capabilities = get_capabilities();
        let images = image_blocks(&result.content);
        if capabilities.images.is_none() || !self.show_images {
            return;
        }
        for (index, image) in images.iter().enumerate() {
            if image.data.is_empty() || image.mime_type.is_empty() {
                continue;
            }
            let converted = self
                .converted_images
                .get(&index)
                .filter(|cached| cached.source_data == image.data && cached.source_mime_type == image.mime_type);
            let image_data = converted.map_or(&*image.data, |cached| cached.converted.data.as_str());
            let image_mime_type =
                converted.map_or(image.mime_type.as_str(), |cached| cached.converted.mime_type.as_str());
            if capabilities.images == Some(ImageProtocol::Kitty) && image_mime_type != "image/png" {
                continue;
            }

            let spacer: ComponentRef = Rc::new(RefCell::new(Spacer::new(1)));
            self.container.add_child(Rc::clone(&spacer));
            self.image_spacers.push(spacer);
            let fallback_theme = Rc::new(ImageTheme {
                fallback_color: Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::ToolOutput, text))),
            });
            let image_component: ComponentRef = Rc::new(RefCell::new(Image::new(
                image_data,
                image_mime_type,
                fallback_theme,
                ImageOptions {
                    max_width_cells: Some(self.image_width_cells),
                    ..Default::default()
                },
                None,
            )));
            self.image_components.push(Rc::clone(&image_component));
            self.container.add_child(image_component);
        }
    }
}
