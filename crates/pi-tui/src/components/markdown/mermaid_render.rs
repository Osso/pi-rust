//! Mermaid fenced-block rendering for `Markdown`: diagram art, warnings and the bordered layout.

use super::*;

impl Markdown {
    pub(super) fn render_mermaid(&self, token: &Token, width: usize) -> Option<Vec<JsString>> {
        if !self.mermaid_enabled {
            return None;
        }
        let Token::Code {
            lang: Some(lang), text, ..
        } = token
        else {
            return None;
        };
        let language = lang.to_utf8().ok()?;
        if !language.split_whitespace().next()?.eq_ignore_ascii_case("mermaid") {
            return None;
        }
        let art = crate::mermaid::render(&text.to_utf8().ok()?)?;
        if art.width > width {
            return None;
        }
        if !self.mermaid_streaming
            && let Some(warnings) = art.warnings.as_ref().filter(|warnings| !warnings.is_empty())
        {
            return Some(self.render_mermaid_warning(token, width, warnings));
        }
        Some(self.render_mermaid_art(art))
    }

    fn render_mermaid_warning(&self, token: &Token, width: usize, warnings: &[String]) -> Vec<JsString> {
        let suffix = if warnings.len() > 1 {
            format!(" (+{} more)", warnings.len() - 1)
        } else {
            String::new()
        };
        let warning = JsString::from(format!("Mermaid diagram not rendered: {}{}", warnings[0], suffix));
        let mut lines = self.render_token(token, width, None, None);
        lines.push(JsString::default());
        lines.push(self.theme.code(&self.theme.mermaid_warning(&warning)));
        lines
    }

    fn render_mermaid_art(&self, art: crate::mermaid::MermaidArt) -> Vec<JsString> {
        art.styled_lines
            .into_iter()
            .map(|line| {
                let mut result = JsString::default();
                for span in line.spans {
                    let text = JsString::from(span.text);
                    let styled = match span.style {
                        crate::mermaid::Style::Empty => text,
                        crate::mermaid::Style::Border => self.theme.mermaid_border(&text),
                        crate::mermaid::Style::Text => self.theme.mermaid_text(&text),
                        crate::mermaid::Style::Edge => self.theme.mermaid_edge(&text),
                        crate::mermaid::Style::EdgeLabel => self.theme.mermaid_edge_label(&text),
                    };
                    result.push_str(styled);
                }
                if result.is_empty() {
                    result = JsString::from("\u{00a0}");
                }
                self.theme.code(&result)
            })
            .collect()
    }
}
