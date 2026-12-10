use pi_ai::types::TextOrImageContent;
use pi_js_compat::{js_format, js_json::JsString};

const MAX_TOOL_OUTPUT_LINES: usize = 100;

fn limit_tool_output_lines(lines: &[JsString]) -> Vec<JsString> {
    if lines.len() <= MAX_TOOL_OUTPUT_LINES {
        return lines.to_vec();
    }
    let head_line_count = MAX_TOOL_OUTPUT_LINES / 2;
    let tail_line_count = MAX_TOOL_OUTPUT_LINES - head_line_count;
    let hidden_line_count = lines.len() - MAX_TOOL_OUTPUT_LINES;
    let mut limited = lines[..head_line_count].to_vec();
    limited.push(js_format!("... ({} more lines hidden)", hidden_line_count));
    limited.extend_from_slice(&lines[lines.len() - tail_line_count..]);
    limited
}

/// Limits `joined` to `MAX_TOOL_OUTPUT_LINES`, keeping a final newline; `None` when it already fits.
fn limit_joined_output(joined: JsString) -> Option<JsString> {
    let final_newline = joined.ends_with("\n");
    let output_without_final_newline = if final_newline {
        joined.slice(0, joined.len().saturating_sub(1))
    } else {
        joined
    };
    let output_lines = output_without_final_newline.split('\n').collect::<Vec<_>>();
    if output_lines.len() <= MAX_TOOL_OUTPUT_LINES {
        return None;
    }
    let mut limited_text = JsString::join(limit_tool_output_lines(&output_lines), "\n");
    if final_newline {
        limited_text.push_str("\n");
    }
    Some(limited_text)
}

/// `limitToolResultContent`.
pub fn limit_tool_result_content(content: &[TextOrImageContent]) -> Vec<TextOrImageContent> {
    let text_block_indexes = content
        .iter()
        .enumerate()
        .filter_map(|(index, item)| matches!(item, TextOrImageContent::Text(_)).then_some(index))
        .collect::<Vec<_>>();
    let Some(first_text_block_index) = text_block_indexes.first().copied() else {
        return content.to_vec();
    };
    let joined = JsString::join(
        text_block_indexes.iter().filter_map(|index| match &content[*index] {
            TextOrImageContent::Text(text) => Some(&text.text),
            TextOrImageContent::Image(_) => None,
        }),
        "\n",
    );
    let Some(limited_text) = limit_joined_output(joined) else {
        return content.to_vec();
    };
    content
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            TextOrImageContent::Text(text) if index == first_text_block_index => {
                let mut text = text.clone();
                text.text = limited_text.clone();
                Some(TextOrImageContent::Text(text))
            }
            TextOrImageContent::Text(_) => None,
            TextOrImageContent::Image(_) => Some(item.clone()),
        })
        .collect()
}
