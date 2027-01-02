//! Static hints for editor drafts. Observe the real merges, without inventing
//! a source profile or running the expensive regex and service preflights.

use mihomo_contract::config::RoutingMode;
use serde_json::Value;

use crate::{
    ConfigError, RuntimeSettings, compiler, policy,
    rules::{self, Directives},
    yaml::{Budget, Mapping},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Global,
    Profile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Profile,
    Runtime,
    Policy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shadow {
    pub layer: Layer,
    pub path: Vec<String>,
    pub immediate: Owner,
    pub final_owner: Owner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    InvalidYaml,
    TooLarge,
    InvalidDirective {
        kind: &'static str,
        index: Option<usize>,
    },
    InvalidRules,
}

/// Positions always refer to the original array, even after insertion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RulePosition {
    pub layer: Layer,
    pub key: &'static str,
    pub index: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OverrideDiagnostics {
    pub shadows: Vec<Shadow>,
    pub errors: Vec<(Layer, Problem)>,
    pub nonterminal_matches: Vec<RulePosition>,
    pub rules_bypassed: Option<RoutingMode>,
    /// The hint list is bounded independently of the compiler's YAML budget.
    pub truncated: bool,
}

const MAX_HINTS: usize = 256;

impl OverrideDiagnostics {
    fn shadow(&mut self, layer: Layer, parent: &[String], key: &str, owner: Owner) {
        // A large shared ancestor must not be copied once per descendant.
        if self.shadows.len() >= MAX_HINTS
            || key.len() + parent.iter().map(String::len).sum::<usize>() > 4096
        {
            self.truncated = true;
            return;
        }
        let mut path = parent.to_vec();
        path.push(key.into());
        if owner != Owner::Profile {
            for prior in &mut self.shadows {
                if prior.path.starts_with(&path) {
                    prior.final_owner = owner;
                }
            }
        }
        self.shadows.push(Shadow {
            layer,
            path,
            immediate: owner,
            final_owner: owner,
        });
    }

    fn parse(
        &mut self,
        budget: &mut Budget,
        layer: Layer,
        text: Option<&str>,
    ) -> (Mapping, Directives) {
        let Some(text) = text else {
            return (Mapping::new(), Directives::default());
        };
        let parsed = budget
            .parse(text.as_bytes())
            .map_err(|error| {
                if matches!(error, ConfigError::TooLarge) {
                    Problem::TooLarge
                } else {
                    Problem::InvalidYaml
                }
            })
            .and_then(|mut patch| {
                let directives = Directives::extract(&mut patch).map_err(|error| {
                    if let ConfigError::InvalidDirective { kind, index } = error {
                        Problem::InvalidDirective { kind, index }
                    } else {
                        Problem::InvalidRules
                    }
                })?;
                Ok((patch, directives))
            });
        match parsed {
            Ok(result) => result,
            Err(problem) => {
                self.errors.push((layer, problem));
                (Mapping::new(), Directives::default())
            }
        }
    }

    fn rules(&mut self, layers: [(Layer, &Mapping, Directives); 2]) {
        let mut order: Vec<(RulePosition, bool)> = Vec::new();
        for (layer, patch, directives) in layers {
            let positions = |key, values: &[Value]| {
                values
                    .iter()
                    .enumerate()
                    .map(|(index, v)| (RulePosition { layer, key, index }, rules::is_match(v)))
                    .collect::<Vec<_>>()
            };
            if let Some(replacement) = patch.get("rules").and_then(Value::as_array) {
                // A direct replacement also erases all earlier insertions.
                for key in [rules::PREPEND, rules::APPEND] {
                    if order.iter().any(|(pos, _)| pos.key == key) {
                        self.shadow(Layer::Global, &[], key, Owner::Profile);
                    }
                }
                order = positions("rules", replacement);
            }
            rules::compose(
                &mut order,
                positions(rules::PREPEND, &directives.prepend),
                positions(rules::APPEND, &directives.append),
                |(_, terminal)| *terminal,
            );
        }
        order.pop();
        for (position, matched) in order {
            if matched {
                if self.nonterminal_matches.len() == MAX_HINTS {
                    self.truncated = true;
                    break;
                }
                self.nonterminal_matches.push(position);
            }
        }
    }
}

/// Report known collisions in merge order. No source bytes, values, parser
/// messages or rule text are included. Paths are data and may contain host
/// names, so render locally only. A draft cannot establish full validity.
#[must_use]
pub fn override_diagnostics(
    global: Option<&str>,
    profile: Option<&str>,
    settings: &RuntimeSettings,
) -> OverrideDiagnostics {
    let mut hints = OverrideDiagnostics {
        rules_bypassed: match settings.mode {
            RoutingMode::Rule => None,
            mode @ (RoutingMode::Global | RoutingMode::Direct) => Some(mode),
        },
        ..OverrideDiagnostics::default()
    };
    let mut budget = Budget::default();
    let (mut merged, first) = hints.parse(&mut budget, Layer::Global, global);
    let (local, second) = hints.parse(&mut budget, Layer::Profile, profile);
    hints.rules([
        (Layer::Global, &merged, first),
        (Layer::Profile, &local, second),
    ]);
    compiler::merge(&mut merged, local.clone(), |path, key| {
        hints.shadow(Layer::Global, path, key, Owner::Profile);
    });

    let source = |path: &[String], key: &str| {
        let section = path
            .iter()
            .try_fold(&local, |map, p| map.get(p)?.as_object());
        if section.is_some_and(|map| map.contains_key(key)) {
            Layer::Profile
        } else {
            Layer::Global
        }
    };
    compiler::apply_settings(&mut merged, settings, |path, key| {
        hints.shadow(source(path, key), path, key, Owner::Runtime);
    });
    for (key, value) in &merged {
        if policy::stripped(key) || key == policy::GEO_UPDATE {
            hints.shadow(source(&[], key), &[], key, Owner::Policy);
        } else if key == "ntp" && value.get(policy::NTP_WRITE).is_some() {
            let path = std::slice::from_ref(key);
            hints.shadow(
                source(path, policy::NTP_WRITE),
                path,
                policy::NTP_WRITE,
                Owner::Policy,
            );
        }
    }
    hints
}
