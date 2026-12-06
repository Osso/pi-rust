//! Inline tokenizers (`marked` `Tokenizer` inline half and `inlineTokens`).

use super::*;

impl Lexer {
    pub(super) fn inline_tokens(&mut self, source: &JsString) -> Vec<Token> {
        let mut masked = source.clone();
        if !self.links.is_empty() {
            masked = mask_reflinks(masked, &self.rules.reflink_search, &self.links);
        }
        masked = mask_global(masked, &self.rules.any_punctuation, |_| Some(JsString::from("++")));
        masked = mask_global(masked, &self.rules.block_skip, |caps| {
            let length = caps.get(0).map_or(0, |m| m.range().len());
            let offset = caps.get(2).map_or(0, |m| m.range().len());
            let repeated = length.saturating_sub(offset + 2);
            Some(JsString::from("[") + JsString::from("a".repeat(repeated)) + JsString::from("]"))
        });

        let mut source = source.clone();
        let mut tokens: Vec<Token> = Vec::new();
        let mut prev_char = JsString::default();
        let mut keep_prev_char = false;

        while !source.is_empty() {
            if !keep_prev_char {
                prev_char = JsString::default();
            }
            keep_prev_char = false;

            if let Some(token) = self
                .escape(&source)
                .or_else(|| self.tag(&source))
                .or_else(|| self.link(&source))
            {
                source = source.slice(token.raw().len(), source.len());
                tokens.push(token);
                continue;
            }

            if let Some(token) = self.reflink(&source) {
                source = source.slice(token.raw().len(), source.len());
                let merge = matches!(token, Token::Text { .. })
                    && tokens.last().is_some_and(|last| matches!(last, Token::Text { .. }));
                if merge {
                    let last = tokens.last_mut().expect("checked above");
                    let raw = token.raw().clone();
                    let text = token.text();
                    last.merge_inline_text(&raw, &text);
                } else {
                    tokens.push(token);
                }
                continue;
            }

            if let Some(token) = self
                .em_strong(&source, &masked, &prev_char)
                .or_else(|| self.codespan(&source))
                .or_else(|| self.br(&source))
                .or_else(|| self.del(&source))
                .or_else(|| self.autolink(&source))
                .or_else(|| if self.in_link { None } else { self.url(&source) })
            {
                source = source.slice(token.raw().len(), source.len());
                tokens.push(token);
                continue;
            }

            let text_token = match next_inline_math_start(&source) {
                Some(end) => self.inline_text(&source.slice(0, end)),
                None => self.inline_text(&source),
            };
            if let Some(token) = text_token {
                source = source.slice(token.raw().len(), source.len());
                let raw = token.raw().clone();
                if !raw.ends_with('_')
                    && let Some(last) = raw.units().last().copied()
                {
                    prev_char = JsString::from_utf16(vec![last]);
                }
                keep_prev_char = true;
                let merge = tokens.last().is_some_and(|last| matches!(last, Token::Text { .. }));
                if merge {
                    let last = tokens.last_mut().expect("checked above");
                    let text = token.text();
                    last.merge_inline_text(&raw, &text);
                } else {
                    tokens.push(token);
                }
                continue;
            }

            panic!("Infinite loop on byte: {}", source.units()[0]);
        }

        tokens
    }

    fn escape(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.escape.captures(source)?;
        Some(Token::Escape {
            raw: caps.get(0)?.text(),
            text: caps.get(1)?.text(),
        })
    }

    fn tag(&mut self, source: &JsString) -> Option<Token> {
        let caps = self.rules.tag.captures(source)?;
        let raw = caps.get(0)?.text();
        if !self.in_link && is_match(&self.rules.start_a_tag, &raw) {
            self.in_link = true;
        } else if self.in_link && is_match(&self.rules.end_a_tag, &raw) {
            self.in_link = false;
        }
        if !self.in_raw_block && is_match(&self.rules.start_pre_script_tag, &raw) {
            self.in_raw_block = true;
        } else if self.in_raw_block && is_match(&self.rules.end_pre_script_tag, &raw) {
            self.in_raw_block = false;
        }
        Some(Token::Html {
            raw: raw.clone(),
            block: false,
            pre: None,
            in_link: Some(self.in_link),
            in_raw_block: Some(self.in_raw_block),
            text: raw,
        })
    }

    fn link(&mut self, source: &JsString) -> Option<Token> {
        let caps = self.rules.link.captures(source)?;
        let mut raw = caps.get(0)?.text();
        let label = caps.get(1)?.text();
        let mut href = caps.get(2)?.text();
        let mut title = caps.get(3).map(|m| m.text());

        let trimmed_url = trim(&href);
        if is_match(&self.rules.start_angle_bracket, &trimmed_url) {
            if !is_match(&self.rules.end_angle_bracket, &trimmed_url) {
                return None;
            }
            let without_close = slice_utf16(&trimmed_url, 0, Some(-1));
            let rtrim_slash = rtrim(without_close, '\\');
            if (trimmed_url.len() - rtrim_slash.len()).is_multiple_of(2) {
                return None;
            }
        } else {
            let last_paren = find_closing_bracket(&href, "()");
            if last_paren == -2 {
                return None;
            }
            if last_paren > -1 {
                let start = if raw.starts_with('!') { 5 } else { 4 };
                let link_len = start + label.len() + last_paren as usize;
                href = slice_utf16(&href, 0, Some(last_paren));
                raw = trim(slice_utf16(&raw, 0, Some(link_len as isize)));
                title = None;
            }
        }

        let mut href = trim(&href);
        if is_match(&self.rules.start_angle_bracket, &href) {
            href = slice_utf16(&href, 1, Some(-1));
        }
        let href = self.rules.any_punctuation.replace_all(&href, "$1");
        let title = title.map(|value| {
            let unquoted = slice_utf16(&value, 1, Some(-1));
            self.rules.any_punctuation.replace_all(unquoted, "$1")
        });
        Some(self.output_link(&raw, &label, href, title))
    }

    fn reflink(&mut self, source: &JsString) -> Option<Token> {
        let caps = match self.rules.reflink.captures(source) {
            Some(caps) => caps,
            None => self.rules.nolink.captures(source)?,
        };
        let link_string = self
            .rules
            .multiple_space_global
            .replace_all(
                caps.get(2)
                    .or_else(|| caps.get(1))
                    .map(|m| m.text())
                    .unwrap_or_default(),
                " ",
            )
            .to_lowercase();
        let Some(link) = self.links.get(&link_string).cloned() else {
            let raw = caps.get(0)?.text().slice(0, 1);
            return Some(Token::Text {
                raw: raw.clone(),
                text: raw,
                escaped: None,
                tokens: None,
                inline_source: None,
            });
        };
        Some(self.output_link(&caps.get(0)?.text(), &caps.get(1)?.text(), link.href, link.title))
    }

    fn output_link(&mut self, raw: &JsString, label: &JsString, href: JsString, title: Option<JsString>) -> Token {
        let text = self.rules.output_link_replace.replace_all(label, "$1");
        let title = title.filter(|value| !value.is_empty());
        self.in_link = true;
        let tokens = self.inline_tokens(&text);
        self.in_link = false;
        if raw.starts_with('!') {
            Token::Image {
                raw: raw.clone(),
                href,
                title: Some(title),
                text,
                tokens,
            }
        } else {
            Token::Link {
                raw: raw.clone(),
                href,
                title: Some(title),
                text,
                tokens,
            }
        }
    }

    fn em_strong(&mut self, source: &JsString, masked: &JsString, prev_char: &JsString) -> Option<Token> {
        let caps = self.rules.em_strong_l_delim.captures(source)?;
        if caps.get(1).is_none() && caps.get(2).is_none() && caps.get(3).is_none() && caps.get(4).is_none() {
            return None;
        }
        if caps.get(4).is_some() && is_match(&self.rules.unicode_alpha_numeric, prev_char) {
            return None;
        }

        let next_char = caps
            .get(1)
            .or_else(|| caps.get(3))
            .map(|m| m.text())
            .unwrap_or_default();
        if !next_char.is_empty() && !prev_char.is_empty() && !is_match(&self.rules.punctuation, prev_char) {
            return None;
        }

        let matched = caps.get(0)?.text();
        let l_length = char::decode_utf16(matched.units().iter().copied()).count() - 1;
        let mut delim_total = l_length as isize;
        let mut mid_delim_total = 0isize;
        let end_regex = if matched.starts_with('*') {
            &self.rules.em_strong_r_delim_ast
        } else {
            &self.rules.em_strong_r_delim_und
        };

        let sliced = slice_utf16(masked, -(source.len() as isize) + l_length as isize, None);
        let mut cursor = 0usize;
        loop {
            let start_unit = cursor;
            let caps = end_regex.captures_from(&sliced, start_unit)?;
            let matched = caps.get(0)?;
            let match_index = matched.start();
            let match_end = matched.end();
            let r_delim = (1..=6).find_map(|index| caps.get(index).map(|m| m.text()));
            let Some(r_delim) = r_delim else {
                cursor = match_end;
                continue;
            };
            let mut r_length = r_delim.len();

            if caps.get(3).is_some() || caps.get(4).is_some() {
                delim_total += r_length as isize;
                cursor = match_end;
                continue;
            } else if (caps.get(5).is_some() || caps.get(6).is_some())
                && l_length % 3 != 0
                && (l_length + r_length) % 3 == 0
            {
                mid_delim_total += r_length as isize;
                cursor = match_end;
                continue;
            }

            delim_total -= r_length as isize;
            if delim_total > 0 {
                cursor = match_end;
                continue;
            }

            r_length = (r_length as isize).min(r_length as isize + delim_total + mid_delim_total) as usize;
            let matched_text = matched.text();
            let last_char_length = char::decode_utf16(matched_text.units().iter().copied())
                .next()?
                .map_or(1, char::len_utf16);
            let raw_end = l_length as isize + match_index as isize + last_char_length as isize + r_length as isize;
            let raw = slice_utf16(source, 0, Some(raw_end));

            if l_length.min(r_length) % 2 == 1 {
                let text = slice_utf16(&raw, 1, Some(-1));
                let tokens = self.inline_tokens(&text);
                return Some(Token::Em { raw, text, tokens });
            }
            let text = slice_utf16(&raw, 2, Some(-2));
            let tokens = self.inline_tokens(&text);
            return Some(Token::Strong { raw, text, tokens });
        }
    }

    fn codespan(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.inline_code.captures(source)?;
        let mut text = self.rules.new_line_char_global.replace_all(caps.get(2)?.text(), " ");
        let has_non_space = is_match(&self.rules.non_space_char, &text);
        let both_ends =
            is_match(&self.rules.starting_space_char, &text) && is_match(&self.rules.ending_space_char, &text);
        if has_non_space && both_ends {
            text = slice_utf16(&text, 1, Some(-1));
        }
        Some(Token::Codespan {
            raw: caps.get(0)?.text(),
            text,
        })
    }

    fn br(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.br.captures(source)?;
        Some(Token::Br {
            raw: caps.get(0)?.text(),
        })
    }

    fn del(&mut self, source: &JsString) -> Option<Token> {
        let caps = self.rules.strict_del.captures(source)?;
        let text = caps.get(2)?.text();
        let tokens = self.inline_tokens(&text);
        Some(Token::Del {
            raw: caps.get(0)?.text(),
            text,
            tokens,
        })
    }

    fn autolink(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.autolink.captures(source)?;
        let value = caps.get(1)?.text();
        let (text, href) = if caps.get(2).map(|m| m.text()) == Some(JsString::from("@")) {
            (value.clone(), (JsString::from("mailto:") + &value))
        } else {
            (value.clone(), value)
        };
        Some(Token::Link {
            raw: caps.get(0)?.text(),
            href,
            title: None,
            text: text.clone(),
            tokens: vec![Token::Text {
                raw: text.clone(),
                text,
                escaped: None,
                tokens: None,
                inline_source: None,
            }],
        })
    }

    fn url(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.url.captures(source)?;
        let mut value = caps.get(0)?.text();
        let (text, href) = if caps.get(2).map(|m| m.text()) == Some(JsString::from("@")) {
            (value.clone(), (JsString::from("mailto:") + &value))
        } else {
            loop {
                let previous = value.clone();
                value = self
                    .rules
                    .backpedal
                    .captures(&value)
                    .and_then(|caps| caps.get(0).map(|m| m.text()))
                    .unwrap_or_default();
                if previous == value {
                    break;
                }
            }
            let prefix = caps.get(1).map(|m| m.text()).unwrap_or_default();
            let href = if prefix == "www." {
                JsString::from("http://") + &value
            } else {
                value.clone()
            };
            (value.clone(), href)
        };
        Some(Token::Link {
            raw: value,
            href,
            title: None,
            text: text.clone(),
            tokens: vec![Token::Text {
                raw: text.clone(),
                text,
                escaped: None,
                tokens: None,
                inline_source: None,
            }],
        })
    }

    fn inline_text(&self, source: &JsString) -> Option<Token> {
        let caps = self.rules.inline_text.captures(source)?;
        let raw = caps.get(0)?.text();
        Some(Token::Text {
            raw: raw.clone(),
            text: raw,
            escaped: Some(self.in_raw_block),
            tokens: None,
            inline_source: None,
        })
    }
}

/// The inline text rule must consume at least one UTF-16 unit before a math opener.
fn next_inline_math_start(source: &JsString) -> Option<usize> {
    let units = source.units();
    (1..units.len()).find(|&index| {
        units[index] == u16::from(b'$')
            || (units[index] == u16::from(b'\\') && matches!(units.get(index + 1), Some(0x28 | 0x5b)))
    })
}

fn mask_global(
    mut text: JsString,
    regex: &Regex,
    mut replacement: impl FnMut(&Captures) -> Option<JsString>,
) -> JsString {
    let mut cursor = 0usize;
    while let Some(caps) = regex.captures_from(&text, cursor) {
        let Some(matched) = caps.get(0) else {
            break;
        };
        let match_start = matched.start();
        let match_end = matched.end();
        if let Some(value) = replacement(&caps) {
            cursor = match_start + value.len();
            text.replace_range(match_start..match_end, value);
        } else {
            cursor = match_end;
        }
        if match_start == match_end {
            if cursor >= text.len() {
                break;
            }
            cursor += 1;
        }
    }
    text
}

fn mask_reflinks(text: JsString, regex: &Regex, links: &HashMap<JsString, LinkDefinition>) -> JsString {
    mask_global(text, regex, |caps| {
        let raw = caps.get(0)?.text();
        let open = raw.units().iter().rposition(|unit| *unit == 91)?;
        let open_utf16 = open;
        let label = slice_utf16(&raw, open_utf16 as isize + 1, Some(-1));
        if !links.contains_key(&label) {
            return None;
        }
        Some(JsString::from("[") + JsString::from("a".repeat(raw.len().saturating_sub(2))) + JsString::from("]"))
    })
}

pub(super) fn replace_last_inline_task(tokens: &mut [Token], task_regex: &Regex) {
    for token in tokens.iter_mut().rev() {
        let inline_source = match token {
            Token::Heading { inline_source, .. }
            | Token::Paragraph { inline_source, .. }
            | Token::Text { inline_source, .. } => inline_source,
            Token::Blockquote { tokens, .. } => {
                replace_last_inline_task(tokens, task_regex);
                continue;
            }
            Token::List { items, .. } => {
                for item in items.iter_mut().rev() {
                    replace_last_inline_task(&mut item.tokens, task_regex);
                }
                continue;
            }
            _ => continue,
        };
        if let Some(source) = inline_source
            && is_match(task_regex, &*source)
        {
            *inline_source = Some(task_regex.replace_all(&*source, ""));
            return;
        }
    }
}
