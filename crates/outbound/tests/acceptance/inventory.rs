//! Compare emitted keys with the pinned decoder graph independently of codegen.
use super::TestResult;
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Deserialize)]
struct Inventory {
    protocols: Vec<Protocol>,
    objects: BTreeMap<String, Object>,
    shared_secondary_decoder: Branch,
}
#[derive(Deserialize)]
struct Protocol {
    #[serde(rename = "type")]
    kind: String,
    build_variants: Vec<Branch>,
    #[serde(default)]
    secondary_decoders: Vec<Branch>,
}
#[derive(Deserialize)]
struct Branch {
    key: Option<String>,
    object: String,
    #[serde(default)]
    selector_values: Vec<String>,
}
#[derive(Deserialize)]
struct Object {
    fields: Vec<Field>,
    decoder_tag: String,
}
#[derive(Deserialize)]
struct Field {
    key: String,
    #[serde(default)]
    flatten: bool,
    #[serde(default)]
    excluded: bool,
    shape: Shape,
}
#[derive(Deserialize)]
struct Shape {
    object: Option<String>,
    element: Option<Box<Self>>,
}

type Fields<'a> = BTreeMap<String, &'a RawValue>;
type Findings = BTreeMap<String, &'static str>;
static SPEC: LazyLock<serde_json::Result<Inventory>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../spec/outbound.json")));

fn selector(fields: &Fields<'_>, key: &str) -> Option<String> {
    serde_json::from_str(fields.get(key)?.get()).ok()
}

impl Inventory {
    fn fields<'a>(&'a self, id: &str, out: &mut BTreeMap<&'a str, &'a Shape>) {
        for field in &self.objects[id].fields {
            if field.excluded {
                continue;
            }
            if field.flatten {
                if let Some(child) = &field.shape.object {
                    self.fields(child, out);
                }
            } else {
                out.insert(&field.key, &field.shape);
            }
        }
    }

    fn inspect(
        &self,
        ids: &[&str],
        fields: &Fields<'_>,
        path: &str,
        findings: &mut Findings,
    ) -> TestResult {
        let mut known = BTreeMap::new();
        for id in ids {
            self.fields(id, &mut known);
        }
        let proxy = ids
            .first()
            .is_some_and(|id| self.objects[*id].decoder_tag == "proxy");
        for (key, raw) in fields {
            let full = format!("{path}{key}");
            let Some(shape) = known.get(key.as_str()) else {
                let spelling = if proxy {
                    key.replace('_', "-")
                } else {
                    key.clone()
                };
                let alias = known.keys().any(|k| k.eq_ignore_ascii_case(&spelling));
                findings.insert(full, if alias { "decoder-alias" } else { "unknown" });
                continue;
            };
            if let Some(child) = &shape.object {
                self.inspect(
                    &[child],
                    &serde_json::from_str(raw.get())?,
                    &format!("{full}."),
                    findings,
                )?;
            } else if let Some(child) = shape.element.as_ref().and_then(|s| s.object.as_ref()) {
                let list: Vec<Fields<'_>> = serde_json::from_str(raw.get())?;
                for (index, entry) in list.iter().enumerate() {
                    self.inspect(&[child], entry, &format!("{full}[{index}]."), findings)?;
                }
            }
        }
        Ok(())
    }

    fn findings(&self, node: &str) -> Result<Findings, Box<dyn std::error::Error>> {
        let mut fields: Fields<'_> = serde_json::from_str(node)?;
        let kind = selector(&fields, "type").ok_or("missing type")?;
        fields.remove("type");
        let protocol = self
            .protocols
            .iter()
            .find(|p| p.kind == kind)
            .ok_or("unknown protocol")?;
        let mut findings = Findings::new();
        let mux = &self.shared_secondary_decoder;
        if let Some(raw) = fields.remove(mux.key.as_deref().ok_or("missing mux key")?) {
            self.inspect(
                &[&mux.object],
                &serde_json::from_str(raw.get())?,
                "smux.",
                &mut findings,
            )?;
        }
        let root = protocol.build_variants.first().ok_or("missing build")?;
        self.inspect(&[&root.object], &fields, "", &mut findings)?;
        if let Some(key) = protocol
            .secondary_decoders
            .first()
            .and_then(|b| b.key.as_deref())
            && let Some(raw) = fields.get(key)
        {
            let options = serde_json::from_str(raw.get())?;
            let label = if kind == "ss" {
                selector(&fields, "plugin")
            } else {
                selector(&options, "mode")
            };
            let ids: Vec<_> = protocol
                .secondary_decoders
                .iter()
                .filter(|branch| {
                    branch.selector_values.is_empty()
                        || label
                            .as_ref()
                            .is_some_and(|s| branch.selector_values.contains(s))
                })
                .map(|b| b.object.as_str())
                .collect();
            self.inspect(&ids, &options, &format!("{key}."), &mut findings)?;
        }
        Ok(findings)
    }
}

pub(super) fn verify(json: &str) -> TestResult {
    let findings = SPEC.as_ref()?.findings(json)?;
    assert!(findings.is_empty(), "{findings:?}");
    Ok(())
}

#[test]
fn misspelled_alias_and_unknown_keys() -> TestResult {
    let invalid = r#"{"type":"ss","plugin":"v2ray-plugin","plugin-opts":{"mode":"websocket","v2ray_http_upgrade":true},
        "routing_mark":1,"serverr":"server","other-key":true}"#;
    let findings = SPEC.as_ref()?.findings(invalid)?;
    assert_eq!(
        findings,
        Findings::from([
            ("routing_mark".into(), "decoder-alias"),
            ("serverr".into(), "unknown"),
            ("other-key".into(), "unknown"),
            ("plugin-opts.v2ray_http_upgrade".into(), "unknown")
        ])
    );
    Ok(())
}
