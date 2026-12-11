use pi_js_compat::js_json::JsString;

/// A decoded HTML entity and its source length in UTF-16 code units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedHtmlEntity {
    pub text: JsString,
    pub length: usize,
}

/// Decode named HTML entities or numeric prefixes using Number.parseInt semantics.
pub fn decode_html_entity(entity: &JsString) -> Option<JsString> {
    decode_entity_units(entity.units())
}

fn decode_entity_units(entity: &[u16]) -> Option<JsString> {
    let Some(number) = entity.strip_prefix(&[u16::from(b'#')]) else {
        return [("amp", "&"), ("lt", "<"), ("gt", ">"), ("quot", "\""), ("apos", "'")]
            .into_iter()
            .find(|(name, _)| entity.iter().copied().eq(name.encode_utf16()))
            .map(|(_, decoded)| decoded.into());
    };
    let (digits, radix) = match number.split_first() {
        Some((&prefix, digits)) if prefix == u16::from(b'x') || prefix == u16::from(b'X') => (digits, 16),
        _ => (number, 10),
    };
    let point = pi_js_compat::number::parse_int(digits, radix);
    if !point.is_finite() {
        return None;
    }
    decode_code_point(point as i64)
}

/// Mirrors the source's direct indexed decoder, including its 16-unit bound.
pub fn decode_html_entity_at(html: &JsString, index: usize) -> Option<DecodedHtmlEntity> {
    const MAX_SEMICOLON_DISTANCE: usize = 16;
    let tail = html.units().get(index.checked_add(1)?..)?;
    let entity_len = tail
        .iter()
        .take(MAX_SEMICOLON_DISTANCE)
        .position(|&unit| unit == u16::from(b';'))?;
    Some(DecodedHtmlEntity {
        text: decode_entity_units(&tail[..entity_len])?,
        length: entity_len + 2, // opening unit and semicolon
    })
}

fn decode_code_point(code_point: i64) -> Option<JsString> {
    let point = u32::try_from(code_point).ok()?;
    // BMP points stay single units, lone surrogates included (`String.fromCodePoint`).
    let units = match u16::try_from(point) {
        Ok(unit) => vec![unit],
        Err(_) => char::from_u32(point)?.encode_utf16(&mut [0; 2]).to_vec(),
    };
    Some(JsString::from_utf16(units))
}
