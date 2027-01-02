//! Resolve anchors and shallow YAML merges here. Only plain JSON-compatible
//! values reach layering, validation and serialization for the Go reader.

use std::{collections::BTreeMap, fmt};

use granit_parser::{Event, Parser, ScalarStyle, StrInput};
use serde_json::{Map, Number, Value};

use crate::{
    ConfigError::{Encoding, InvalidYaml, TooLarge},
    MAX_CONFIG_BYTES, Result,
};

pub(crate) type Mapping = Map<String, Value>;

const DEPTH: usize = 32;
const MAX_NODES: usize = 200_000;
const MAX_EVENTS: usize = 300_000;

/// Charge original nodes, retained anchors and every alias copy, including
/// keys and discarded merge entries. Node counts alone cannot bound a large
/// scalar referenced by thousands of aliases.
#[derive(Default)]
pub(crate) struct Budget {
    input_bytes: usize,
    nodes: usize,
    bytes: usize,
}

impl Budget {
    fn node(&mut self, depth: usize, bytes: usize) -> Result<()> {
        if depth > DEPTH || self.nodes >= MAX_NODES {
            return Err(InvalidYaml);
        }
        if bytes > MAX_CONFIG_BYTES - self.bytes {
            return Err(TooLarge);
        }
        self.nodes += 1;
        self.bytes += bytes;
        Ok(())
    }

    fn reserve_tree(&mut self, value: &Value, depth: usize) -> Result<()> {
        self.node(depth, value.as_str().map_or(0, str::len))?;
        match value {
            Value::Array(items) => {
                for item in items {
                    self.reserve_tree(item, depth + 1)?;
                }
            }
            Value::Object(map) => {
                for (key, item) in map {
                    self.node(depth + 1, key.len())?;
                    self.reserve_tree(item, depth + 1)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn parse(&mut self, bytes: &[u8]) -> Result<Mapping> {
        if bytes.len() > MAX_CONFIG_BYTES - self.input_bytes {
            return Err(TooLarge);
        }
        self.input_bytes += bytes.len();
        let input = std::str::from_utf8(bytes).map_err(|_| InvalidYaml)?;
        let input = input.strip_prefix('\u{feff}').unwrap_or(input);
        let options = granit_parser::options! {
            disallow_directives: true,
            emit_comments: false,
            flow_nesting_limit: DEPTH,
            block_nesting_limit: DEPTH,
        };
        let mut doc = Document {
            parser: Parser::new_from_str_with_options(input, options),
            events_left: MAX_EVENTS,
            anchors: BTreeMap::new(),
            budget: self,
        };
        if doc.next()? != Event::StreamStart || !matches!(doc.next()?, Event::DocumentStart(..)) {
            return Err(InvalidYaml);
        }
        let first = doc.next()?;
        let Value::Object(root) = doc.value(first, 1)? else {
            return Err(InvalidYaml);
        };
        if doc.next()? != Event::DocumentEnd || doc.next()? != Event::StreamEnd {
            return Err(InvalidYaml);
        }
        Ok(root)
    }
}

struct Document<'input, 'budget> {
    parser: Parser<'input, StrInput<'input>>,
    events_left: usize,
    anchors: BTreeMap<usize, Value>,
    budget: &'budget mut Budget,
}

impl<'a> Document<'a, '_> {
    fn next(&mut self) -> Result<Event<'a>> {
        self.events_left = self.events_left.checked_sub(1).ok_or(InvalidYaml)?;
        let (event, _) = self
            .parser
            .next()
            .ok_or(InvalidYaml)?
            .map_err(|_| InvalidYaml)?;
        Ok(event)
    }

    fn mapping(&mut self, depth: usize) -> Result<Mapping> {
        let mut explicit = Mapping::new();
        let mut inherited = None;
        loop {
            let key = self.next()?;
            match key {
                Event::MappingEnd => break,
                Event::Scalar(ref name, ScalarStyle::Plain, 0, None) if name == "<<" => {
                    if inherited.is_some() {
                        return Err(InvalidYaml);
                    }
                    let first = self.next()?;
                    inherited = Some(self.value(first, depth + 1)?);
                }
                _ => {
                    let key = self.key(key, depth + 1)?;
                    if key == "<<" || explicit.contains_key(&key) {
                        return Err(InvalidYaml);
                    }
                    let first = self.next()?;
                    explicit.insert(key, self.value(first, depth + 1)?);
                }
            }
        }

        // Defer until all explicit keys are known. Move entries without
        // cloning, filling only holes, in YAML 1.1 merge source order.
        match inherited {
            Some(Value::Array(sources)) => {
                for source in sources {
                    inherit(&mut explicit, source)?;
                }
            }
            Some(source) => inherit(&mut explicit, source)?,
            None => {}
        }
        Ok(explicit)
    }

    fn key(&mut self, event: Event<'a>, depth: usize) -> Result<String> {
        match event {
            Event::Scalar(key, _, id, None) => {
                self.budget.node(depth, key.len())?;
                if id != 0 {
                    self.budget.node(depth, key.len())?;
                    self.anchors.insert(id, Value::String(key.to_string()));
                }
                Ok(key.into_owned())
            }
            Event::Alias(id) => {
                let key = self
                    .anchors
                    .get(&id)
                    .and_then(Value::as_str)
                    .ok_or(InvalidYaml)?;
                self.budget.node(depth, key.len())?;
                Ok(key.to_owned())
            }
            _ => Err(InvalidYaml),
        }
    }

    fn value(&mut self, event: Event<'a>, depth: usize) -> Result<Value> {
        let anchor = event.anchor_id();
        if let Event::Alias(id) = event {
            // Only completed nodes are registered, so a reference to an
            // ancestor (including self) fails without following a cycle.
            let target = self.anchors.get(&id).ok_or(InvalidYaml)?;
            self.budget.reserve_tree(target, depth)?;
            return Ok(target.clone());
        }
        let bytes = match &event {
            Event::Scalar(s, ..) => s.len(),
            _ => 0,
        };
        self.budget.node(depth, bytes)?;
        let value = match event {
            Event::MappingStart(_, _, None) => Value::Object(self.mapping(depth)?),
            Event::SequenceStart(_, _, None) => {
                let mut values = Vec::new();
                loop {
                    let first = self.next()?;
                    if first == Event::SequenceEnd {
                        break;
                    }
                    values.push(self.value(first, depth + 1)?);
                }
                Value::Array(values)
            }
            Event::Scalar(s, style, _, None) => scalar(s, style),
            _ => return Err(InvalidYaml),
        };
        if let Some(id) = anchor {
            self.budget.reserve_tree(&value, depth)?;
            self.anchors.insert(id, value.clone());
        }
        Ok(value)
    }
}

fn inherit(map: &mut Mapping, source: Value) -> Result<()> {
    let Value::Object(source) = source else {
        return Err(InvalidYaml);
    };
    for (key, value) in source {
        map.entry(key).or_insert(value);
    }
    Ok(())
}

fn scalar(s: std::borrow::Cow<'_, str>, style: ScalarStyle) -> Value {
    if style == ScalarStyle::Plain {
        match s.as_ref() {
            "" | "~" | "null" | "Null" | "NULL" => return Value::Null,
            "true" | "True" | "TRUE" => return Value::Bool(true),
            "false" | "False" | "FALSE" => return Value::Bool(false),
            _ => {}
        }
        if let Ok(n) = s.parse::<Number>() {
            return Value::Number(n);
        }
    }
    Value::String(s.into_owned())
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Mapping> {
    Budget::default().parse(bytes)
}

#[derive(Default)]
struct Output {
    text: String,
    full: bool,
}

impl fmt::Write for Output {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.len() > MAX_CONFIG_BYTES - self.text.len() {
            self.full = true;
            return Err(fmt::Error);
        }
        self.text.push_str(s);
        Ok(())
    }
}

pub(crate) fn emit(root: Mapping) -> Result<String> {
    let value = Value::Object(root);
    // Runtime settings and injection add nodes after parsing.
    Budget::default().reserve_tree(&value, 1)?;
    let mut output = Output::default();
    let mut options = serde_saphyr::SerializerOptions::default();
    options.quote_all = true;
    serde_saphyr::to_fmt_writer_with_options(&mut output, &value, options)
        .map_err(|_| if output.full { TooLarge } else { Encoding })?;
    Ok(output.text)
}
