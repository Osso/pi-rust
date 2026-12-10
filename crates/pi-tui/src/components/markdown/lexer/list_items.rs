//! List block lexing for [`Lexer`]: list detection, item consumption and continuation lines,
//! nested item lexing, and loose-list paragraph wrapping.

use super::*;

/// UTF-16 index of the first non-space unit, or -1 when the text is all spaces.
fn first_non_space(text: &JsString) -> isize {
    text.units().iter().position(|ch| *ch != 32).map_or(-1, |i| i as isize)
}

struct ListInterruptions {
    next_bullet: Regex,
    hr_regex: Regex,
    fences_begin: Regex,
    heading_begin: Regex,
    html_begin: Regex,
    blockquote_begin: Regex,
}

impl ListInterruptions {
    fn new(indent: isize) -> Self {
        let indent_usize = usize::try_from(indent).unwrap_or(0);
        let indent_regex = indent_usize.saturating_sub(1).min(3);
        let next_bullet = rx(&"^ {0,{indent}}(?:[*+-]|\\d{1,9}[.)])((?:[ \\t][^\\n]*)?(?:\\n|$))"
            .replace("{indent}", &indent_regex.to_string()));
        let hr_regex = rx(&"^ {0,{indent}}((?:- *){3,}|(?:_ *){3,}|(?:\\* *){3,})(?:\\n+|$)"
            .replace("{indent}", &indent_regex.to_string()));
        let fences_begin = rx(&"^ {0,{indent}}(?:```|~~~)".replace("{indent}", &indent_regex.to_string()));
        let heading_begin = rx(&"^ {0,{indent}}#".replace("{indent}", &indent_regex.to_string()));
        let html_begin = rx(&"(?i)^ {0,{indent}}<(?:[a-z].*>|!--)".replace("{indent}", &indent_regex.to_string()));
        let blockquote_begin = rx(&"^ {0,{indent}}>".replace("{indent}", &indent_regex.to_string()));
        Self {
            next_bullet,
            hr_regex,
            fences_begin,
            heading_begin,
            html_begin,
            blockquote_begin,
        }
    }

    fn matches_next(&self, line: &JsString) -> bool {
        is_match(&self.fences_begin, line)
            || is_match(&self.heading_begin, line)
            || is_match(&self.html_begin, line)
            || is_match(&self.blockquote_begin, line)
            || is_match(&self.next_bullet, line)
            || is_match(&self.hr_regex, line)
    }

    fn matches_lazy(&self, line: &JsString) -> bool {
        is_match(&self.fences_begin, line) || is_match(&self.heading_begin, line) || is_match(&self.hr_regex, line)
    }
}

impl Lexer {
    pub(super) fn list(&mut self, source: &JsString) -> Option<Token> {
        let (is_ordered, start, bull) = self.list_marker(source)?;
        let item_pattern = "^( {0,3}{bull})((?:[\\t ][^\\n]*)?(?:\\n|$))".replace("{bull}", &bull);
        let item_regex = rx(&item_pattern);

        let mut source = source.clone();
        let mut list_raw = JsString::default();
        let mut loose = false;
        let mut ends_with_blank_line = false;
        let mut items: Vec<ListItem> = Vec::new();
        let mut cap = item_regex.captures(&source)?;

        while !source.is_empty() {
            if is_match(&self.rules.hr, &source) {
                break;
            }

            let (raw, item_contents) = self.consume_list_item(&mut source, &cap)?;

            if !loose && ends_with_blank_line {
                loose = true;
            } else if !loose && is_match(&self.rules.double_blank_line, &raw) {
                ends_with_blank_line = true;
            }

            items.push(ListItem {
                token_type: ListItemType::ListItem,
                raw: raw.clone(),
                task: is_match(&self.rules.list_is_task, &item_contents),
                checked: None,
                loose: false,
                text: item_contents,
                tokens: Vec::new(),
            });
            list_raw.push_str(&raw);

            cap = match item_regex.captures(&source) {
                Some(cap) => cap,
                None => break,
            };
        }

        let last = items.last_mut()?;
        last.raw = trim_end(&last.raw);
        last.text = trim_end(&last.text);
        list_raw = trim_end(&list_raw);

        loose = self.lex_list_items(&mut items, loose);
        if loose {
            Self::wrap_loose_list_items(&mut items);
        }

        Some(Token::List {
            raw: list_raw,
            ordered: is_ordered,
            start,
            loose,
            items,
        })
    }

    fn list_marker(&self, source: &JsString) -> Option<(bool, ListStart, String)> {
        let caps = self.rules.list.captures(source)?;
        let bull_raw = trim(caps.get(1)?.text());
        let is_ordered = bull_raw.len() > 1;
        let start = if is_ordered {
            ListStart::Number(
                bull_raw.units()[..bull_raw.len() - 1]
                    .iter()
                    .fold(0u64, |n, u| n * 10 + u64::from(*u - 48)),
            )
        } else {
            ListStart::Empty(JsString::default())
        };
        let bull = if is_ordered {
            format!(r"\d{{1,9}}\{}", char::from_u32(u32::from(*bull_raw.units().last()?))?)
        } else {
            format!(r"\{}", char::from_u32(u32::from(bull_raw.units()[0]))?)
        };
        Some((is_ordered, start, bull))
    }

    fn consume_list_item(&self, source: &mut JsString, cap: &Captures) -> Option<(JsString, JsString)> {
        let mut raw = cap.get(0)?.text();
        let cap1 = cap.get(1)?.text();
        let cap2 = cap.get(2)?.text();
        *source = source.slice(raw.len(), source.len());

        let first_line = cap2.split('\n').next().unwrap_or_default();
        let line = expand_tabs(&first_line, cap1.len());
        let next_line = source.split('\n').next().unwrap_or_default();
        let blank_line = trim(&line).is_empty();

        let (indent, mut item_contents) = Self::first_list_item_line(&line, cap1.len(), blank_line);

        if blank_line && is_match(&self.rules.blank_line, &next_line) {
            raw.push_str(&next_line);
            raw.push_str("\n");
            let consumed = (next_line.len() + 1).min(source.len());
            *source = source.slice(consumed, source.len());
        } else {
            self.extend_list_item(source, &mut raw, &mut item_contents, line, blank_line, indent);
        }
        Some((raw, item_contents))
    }

    fn first_list_item_line(line: &JsString, bullet_width: usize, blank_line: bool) -> (isize, JsString) {
        if blank_line {
            return (bullet_width as isize + 1, JsString::default());
        }
        let search = first_non_space(line);
        let indent = if search > 4 { 1 } else { search };
        let content_start = usize::try_from(indent).unwrap_or(0);
        let item_contents = slice_utf16(line, content_start as isize, None);
        (indent + bullet_width as isize, item_contents)
    }

    fn extend_list_item(
        &self,
        source: &mut JsString,
        raw: &mut JsString,
        item_contents: &mut JsString,
        mut line: JsString,
        mut blank_line: bool,
        indent: isize,
    ) {
        let interruptions = ListInterruptions::new(indent);
        while !source.is_empty() {
            let raw_line = source.split('\n').next().unwrap_or_default();
            let next_without_tabs = self.rules.tab_char_global.replace_all(&raw_line, "    ");
            if interruptions.matches_next(&raw_line) {
                break;
            }
            if first_non_space(&next_without_tabs) >= indent || trim(&raw_line).is_empty() {
                item_contents.push_str("\n");
                item_contents.push_str(slice_utf16(&next_without_tabs, indent, None));
            } else {
                if blank_line || self.ends_lazy_continuation(&line, &interruptions) {
                    break;
                }
                item_contents.push_str("\n");
                item_contents.push_str(&raw_line);
            }
            blank_line = trim(&raw_line).is_empty();
            raw.push_str(&raw_line);
            raw.push_str("\n");
            let consumed = (raw_line.len() + 1).min(source.len());
            *source = source.slice(consumed, source.len());
            line = slice_utf16(&next_without_tabs, indent, None);
        }
    }

    /// Whether the previous `line` stops a lazy continuation: it is indented four or more columns
    /// after tab expansion, or it matches a lazy-continuation interruption.
    fn ends_lazy_continuation(&self, line: &JsString, interruptions: &ListInterruptions) -> bool {
        let line_with_tabs = self.rules.tab_char_global.replace_all(line, "    ");
        first_non_space(&line_with_tabs) >= 4 || interruptions.matches_lazy(line)
    }

    fn lex_list_items(&mut self, items: &mut [ListItem], mut loose: bool) -> bool {
        for item in items {
            self.top = false;
            let mut item_tokens = Vec::new();
            self.block_tokens(&item.text.clone(), &mut item_tokens, false);
            item.tokens = item_tokens;

            self.lex_task_checkbox(item, loose);

            if !loose {
                let spacers: Vec<&Token> = item
                    .tokens
                    .iter()
                    .filter(|token| matches!(token, Token::Space { .. }))
                    .collect();
                loose = !spacers.is_empty() && spacers.iter().any(|token| is_match(&self.rules.any_line, token.raw()));
            }
        }
        loose
    }

    fn lex_task_checkbox(&self, item: &mut ListItem, loose: bool) {
        if item.task
            && item
                .tokens
                .first()
                .is_some_and(|token| matches!(token, Token::Text { .. } | Token::Paragraph { .. }))
        {
            item.text = self.rules.list_replace_task.replace_all(&item.text, "");
            let first = item.tokens.first_mut().expect("checked above");
            first.replace_raw_and_text(&self.rules.list_replace_task);
            replace_last_inline_task(&mut item.tokens, &self.rules.list_replace_task);

            if let Some(task_raw) = self.rules.list_task_checkbox.find(&item.raw) {
                let checkbox_raw = task_raw.text() + JsString::from(" ");
                let checked = task_raw.text() != "[ ]";
                item.checked = Some(checked);
                let checkbox = Token::Checkbox {
                    raw: checkbox_raw.clone(),
                    checked,
                };
                Self::insert_task_checkbox(item, loose, checkbox_raw, checkbox);
            }
        } else if item.task {
            item.task = false;
        }
    }

    fn insert_task_checkbox(item: &mut ListItem, loose: bool, checkbox_raw: JsString, checkbox: Token) {
        if loose {
            let first = item.tokens.first_mut().expect("checked above");
            match first {
                Token::Paragraph { raw, text, tokens, .. }
                | Token::Text {
                    raw,
                    text,
                    tokens: Some(tokens),
                    ..
                } => {
                    *raw = checkbox_raw.clone() + &*raw;
                    *text = checkbox_raw + &*text;
                    tokens.insert(0, checkbox);
                }
                _ => {
                    item.tokens.insert(
                        0,
                        Token::Paragraph {
                            raw: checkbox_raw.clone(),
                            text: checkbox_raw,
                            tokens: vec![checkbox],
                            inline_source: None,
                        },
                    );
                }
            }
        } else {
            item.tokens.insert(0, checkbox);
        }
    }

    fn wrap_loose_list_items(items: &mut [ListItem]) {
        for item in items {
            item.loose = true;
            for token in &mut item.tokens {
                if matches!(token, Token::Text { .. }) {
                    Self::wrap_loose_text(token);
                }
            }
        }
    }

    fn wrap_loose_text(token: &mut Token) {
        let replacement = match std::mem::replace(
            token,
            Token::Space {
                raw: JsString::default(),
            },
        ) {
            Token::Text {
                raw,
                text,
                tokens,
                inline_source,
                ..
            } => Token::Paragraph {
                raw,
                text,
                tokens: tokens.unwrap_or_default(),
                inline_source,
            },
            other => other,
        };
        *token = replacement;
    }
}
