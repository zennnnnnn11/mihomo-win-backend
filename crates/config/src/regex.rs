//! Syntax preflight only. The service must still run the pinned core's `-t`.

use fancy_regex::RegexBuilder;
use serde_json::Value;

use crate::{ConfigError, Result, policy::field, yaml::Mapping};

struct Checks {
    remaining: usize,
}

impl Checks {
    fn pattern(&mut self, pattern: &str, location: &str) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or(ConfigError::Policy("too many regexes"))?;
        if pattern.len() > 4096
            || RegexBuilder::new(pattern)
                .delegate_size_limit(2 * 1024 * 1024)
                .build()
                .is_err()
        {
            return Err(ConfigError::InvalidRegex {
                location: location.to_owned(),
            });
        }
        Ok(())
    }

    fn filters(&mut self, item: &Value, path: &str) -> Result<()> {
        for (key, value) in item
            .as_object()
            .ok_or(ConfigError::Policy("filter owner"))?
        {
            let normalized = field(key);
            if matches!(normalized.as_str(), "filter" | "exclude-filter") {
                let raw = value.as_str().ok_or(ConfigError::Policy("filter"))?;
                for (i, part) in raw.split('`').enumerate() {
                    self.pattern(part, &format!("{path}.{normalized}[{i}]"))?;
                }
            }
        }
        Ok(())
    }

    fn rules(&mut self, rules: &Value, path: &str, target: bool) -> Result<()> {
        for (i, value) in rules
            .as_array()
            .ok_or(ConfigError::Policy("rules"))?
            .iter()
            .enumerate()
        {
            let rule = value.as_str().ok_or(ConfigError::Policy("rule"))?;
            let Some((kind, rest)) = rule.split_once(',') else {
                continue;
            };
            let payload = if target {
                rest.rsplit_once(',').map_or(rest, |(p, _)| p)
            } else {
                rest
            };
            self.rule(kind.trim(), payload, &format!("{path}[{i}]"), 0)?;
        }
        Ok(())
    }

    fn rule(&mut self, kind: &str, payload: &str, path: &str, depth: usize) -> Result<()> {
        match kind.to_ascii_uppercase().as_str() {
            "DOMAIN-REGEX" | "PROCESS-NAME-REGEX" | "PROCESS-PATH-REGEX" => {
                // ParseRulePayload trims each comma-separated field before rejoining.
                if payload.len() > 4096 {
                    return Err(ConfigError::InvalidRegex {
                        location: path.into(),
                    });
                }
                let pattern = payload
                    .split(',')
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(",");
                self.pattern(&pattern, path)?;
            }
            "AND" | "OR" | "NOT" | "SUB-RULE" => {
                if depth >= 16 {
                    return Err(ConfigError::Policy("nested rule depth"));
                }
                // SUB-RULE wraps a single parenthesized rule. AND/OR/NOT
                // have an extra outer pair around their list of rules.
                let rule_level = if kind.eq_ignore_ascii_case("SUB-RULE") {
                    1
                } else {
                    2
                };
                let mut balance = 0usize;
                let mut start = 0;
                for (offset, ch) in payload.char_indices() {
                    if ch == '(' {
                        balance += 1;
                        if balance == rule_level {
                            start = offset + 1;
                        }
                    } else if ch == ')' {
                        if balance == rule_level
                            && let Some((inner, pattern)) = payload[start..offset].split_once(',')
                        {
                            self.rule(inner.trim(), pattern, path, depth + 1)?;
                        }
                        balance =
                            balance
                                .checked_sub(1)
                                .ok_or_else(|| ConfigError::InvalidRegex {
                                    location: path.into(),
                                })?;
                    }
                }
                if balance != 0 {
                    return Err(ConfigError::InvalidRegex {
                        location: path.into(),
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(crate) fn validate(root: &Mapping) -> Result<()> {
    let mut checks = Checks { remaining: 4096 };
    if let Some(groups) = root.get("proxy-groups") {
        for (i, group) in groups
            .as_array()
            .ok_or(ConfigError::Policy("proxy-groups"))?
            .iter()
            .enumerate()
        {
            checks.filters(group, &format!("proxy-groups[{i}]"))?;
        }
    }
    if let Some(providers) = root.get("proxy-providers").and_then(Value::as_object) {
        for (name, provider) in providers {
            checks.filters(provider, &format!("proxy-providers.{name}"))?;
        }
    }
    if let Some(rules) = root.get("rules") {
        checks.rules(rules, "rules", true)?;
    }
    if let Some(subs) = root.get("sub-rules") {
        for (name, rules) in subs.as_object().ok_or(ConfigError::Policy("sub-rules"))? {
            checks.rules(rules, &format!("sub-rules.{name}"), true)?;
        }
    }
    if let Some(providers) = root.get("rule-providers").and_then(Value::as_object) {
        for (name, provider) in providers {
            if provider["behavior"] == "classical"
                && let Some(rules) = provider.get("payload")
            {
                checks.rules(rules, &format!("rule-providers.{name}.payload"), false)?;
            }
        }
    }
    Ok(())
}
