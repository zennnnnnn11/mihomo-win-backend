use std::borrow::Borrow;

use serde::{Serialize, Serializer, ser::Error as _};
use thiserror::Error;

use crate::OutboundNode;

/// Errors returned when encoding an outbound configuration.
#[derive(Debug, Error)]
pub enum OutboundError {
    #[error("sudoku.padding-rate must be finite")]
    NonFinitePaddingRate,
    #[error("failed to serialize outbound configuration")]
    Json(#[from] serde_json::Error),
}

#[derive(Serialize)]
struct Document<'a> {
    proxies: &'a [OutboundNode],
}

fn check_rate(rate: Option<f64>) -> Result<(), OutboundError> {
    if rate.is_some_and(|value| !value.is_finite()) {
        return Err(OutboundError::NonFinitePaddingRate);
    }
    Ok(())
}

fn validate(nodes: &[OutboundNode]) -> Result<(), OutboundError> {
    for node in nodes {
        if let OutboundNode::Sudoku(sudoku) = node {
            check_rate(sudoku.padding_rate)?;
        }
    }
    Ok(())
}

// Also prevent serde_json's default non-finite → null conversion when callers
// serialize an individual model directly through Serde.
pub(super) fn finite<S: Serializer>(
    rate: impl Borrow<Option<f64>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let rate = *rate.borrow();
    check_rate(rate).map_err(S::Error::custom)?;
    rate.serialize(serializer)
}

// Mihomo reads JSON through YAML too. Escape only the additional characters
// YAML readers reject or treat as line breaks inside double-quoted strings.
fn encode<T: Serialize + ?Sized>(value: &T) -> Result<String, OutboundError> {
    let json = serde_json::to_string(value)?;
    let mut output = String::new();
    let mut start = 0;
    for (offset, ch) in json.char_indices().filter(|&(_, ch)| {
        matches!(
            ch,
            '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}' | '\u{fffe}' | '\u{ffff}'
        )
    }) {
        output.push_str(&json[start..offset]);
        let escape = format!("\\u{:04x}", u32::from(ch));
        output.push_str(&escape);
        start = offset + ch.len_utf8();
    }
    if start == 0 {
        return Ok(json);
    }
    output.push_str(&json[start..]);
    Ok(output)
}

/// Encode one tagged proxy as compact JSON.
///
/// # Errors
/// Returns an error for a non-finite padding rate or a serialization failure.
pub fn to_json(node: &OutboundNode) -> Result<String, OutboundError> {
    validate(std::slice::from_ref(node))?;
    encode(node)
}

/// Encode a JSON document containing a proxies array, preserving node order.
///
/// # Errors
/// Returns an error if any node has a non-finite padding rate or serialization fails.
pub fn to_proxies_json(nodes: &[OutboundNode]) -> Result<String, OutboundError> {
    validate(nodes)?;
    encode(&Document { proxies: nodes })
}

/// Encode a YAML proxies mapping with a JSON flow sequence and one trailing newline.
///
/// # Errors
/// Returns an error if any node has a non-finite padding rate or serialization fails.
pub fn to_proxies_yaml(nodes: &[OutboundNode]) -> Result<String, OutboundError> {
    validate(nodes)?;
    Ok(format!("proxies: {}\n", encode(nodes)?))
}
