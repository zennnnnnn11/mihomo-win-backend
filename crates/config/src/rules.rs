//! Override-only directives. Move the original values so no rule is duplicated
//! or expanded outside the parser's shared node and byte budgets.

use crate::{ConfigError, Result, yaml::Mapping};
use serde_json::Value;

pub(super) const PREPEND: &str = "prepend-rules";
pub(super) const APPEND: &str = "append-rules";

fn take(patch: &mut Mapping, kind: &'static str) -> Result<Vec<Value>> {
    let Some(value) = patch.shift_remove(kind) else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = value else {
        return Err(ConfigError::InvalidDirective { kind, index: None });
    };
    if let Some(index) = items
        .iter()
        .position(|v| v.as_str().is_none_or(|s| s.trim().is_empty()))
    {
        return Err(ConfigError::InvalidDirective {
            kind,
            index: Some(index),
        });
    }
    Ok(items)
}

pub(super) fn is_match(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|s| s.split_once(','))
        .is_some_and(|(kind, target)| {
            kind.trim_ascii().eq_ignore_ascii_case("MATCH")
                && !target.trim_ascii().is_empty()
                && !target.contains(',')
        })
}

// The diagnostics pass uses the same ordering with source positions attached.
pub(super) fn compose<T>(
    base: &mut Vec<T>,
    mut prepend: Vec<T>,
    append: Vec<T>,
    terminal: impl FnOnce(&T) -> bool,
) {
    let last = if base.last().is_some_and(terminal) {
        base.pop()
    } else {
        None
    };
    prepend.append(base);
    prepend.extend(append);
    prepend.extend(last);
    *base = prepend;
}

#[derive(Default)]
pub(super) struct Directives {
    pub(super) prepend: Vec<Value>,
    pub(super) append: Vec<Value>,
}

impl Directives {
    pub(super) fn extract(patch: &mut Mapping) -> Result<Self> {
        if let Some(value) = patch.get("rules") {
            let rules = value.as_array().ok_or(ConfigError::Policy("rules"))?;
            if !rules.iter().all(Value::is_string) {
                return Err(ConfigError::Policy("rule"));
            }
        }
        Ok(Self {
            prepend: take(patch, PREPEND)?,
            append: take(patch, APPEND)?,
        })
    }

    pub(super) fn apply(self, root: &mut Mapping) -> Result<()> {
        if self.prepend.is_empty() && self.append.is_empty() {
            return Ok(());
        }
        let list = root
            .entry("rules")
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or(ConfigError::Policy("rules"))?;
        compose(list, self.prepend, self.append, is_match);
        Ok(())
    }
}
