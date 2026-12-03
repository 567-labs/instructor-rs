use crate::{
    schema::{schema, Schema},
    ResponseModel,
};
use std::{marker::PhantomData, sync::Arc};

use jiter::{JsonValue, PartialMode};
use serde::Deserialize;

use super::{Boundaries, Decoder, Error, PartialEvent, PartialModel, Value, MAX_BUFFER};

pub(super) struct Snapshots<T> {
    json: String,
    received: usize,
    preview: Value,
    boundaries: Boundaries,
    closed: bool,
    string_value: bool,
    context: Value,
    schema: Arc<Schema>,
    model: PhantomData<fn() -> T>,
}

impl<T: ResponseModel> Snapshots<T> {
    pub fn new(context: Value) -> Self {
        Self {
            json: String::new(),
            received: 0,
            preview: Value::Null,
            boundaries: Boundaries::default(),
            closed: false,
            string_value: false,
            context,
            schema: schema::<T>(),
            model: PhantomData,
        }
    }

    fn append(&mut self, mut text: &str) -> Result<(), Error> {
        self.received += text.len();
        if self.received > MAX_BUFFER {
            return Err(Error::Protocol("partial model exceeds 16 MiB".into()));
        }
        while let Some(mut ch) = self.boundaries.advance(&mut self.json, &mut text)? {
            text = &text[ch.len_utf8()..];
            // Repair raw controls in strings before tracking escapes. Between
            // tokens a control must remain a separator (e.g. "1\n2").
            if !self.boundaries.quoted && ch.is_control() {
                ch = ' ';
            } else if ch < ' ' {
                continue;
            }
            if self.json.is_empty() {
                if ch == ' ' {
                    continue;
                }
                if ch != '{' {
                    return Err(Error::Protocol(
                        "expected an object in the partial stream".into(),
                    ));
                }
            }
            if self.closed {
                if ch != ' ' {
                    return Err(Error::Protocol("trailing data after partial object".into()));
                }
                continue;
            }
            if ch == '"' && !self.boundaries.quoted {
                self.string_value = self.json.trim_end().ends_with(':');
            }
            self.json.push(ch);
            self.closed = self.boundaries.read(ch)?;
        }
        Ok(())
    }
}

impl<T: ResponseModel + PartialModel> Decoder for Snapshots<T> {
    type Item = PartialEvent<T>;

    fn read(&mut self, fragment: &mut &str) -> Result<Option<Self::Item>, Error> {
        if fragment.is_empty() {
            return Ok(None);
        }
        self.append(std::mem::take(fragment))?;
        if self.closed || self.json.is_empty() {
            self.preview = Value::Null;
            return Ok(None);
        }
        // Jiter is also the prefix parser used by Python Instructor. When an
        // unfinished string cannot yet inhabit its Rust type (e.g. an enum),
        // retry without that string to keep the earlier fields available.
        for mode in [PartialMode::TrailingStrings, PartialMode::On] {
            let parsed = JsonValue::parse_with_config(self.json.trim().as_bytes(), false, mode)
                .map_err(|e| Error::Protocol(format!("invalid partial JSON: {e}")))?;
            let mut value = &mut self.preview;
            if serde_value(&parsed, value).is_none() {
                continue;
            }
            // In trailing-strings mode Jiter includes an unfinished value
            // (but not a field name) as the object's last entry. Mark it
            // open so an enum tag cannot select a validator prematurely.
            let unfinished_value = self.boundaries.quoted
                && self.string_value
                && matches!(mode, PartialMode::TrailingStrings);
            let path = open_path(
                &parsed,
                self.boundaries.depth + usize::from(unfinished_value),
            );
            let mut path = path.as_slice();
            if let Some(key) = self.schema.wrapper {
                let Some(content) = value.get_mut(key) else {
                    continue;
                };
                value = content;
                if let Some((_, tail)) = path.split_first().filter(|(head, _)| head.as_str() == key)
                {
                    path = tail;
                } else if value.is_object() || value.is_array() {
                    let mut model = T::deserialize(value.take())
                        .map_err(|e| Error::Validation(e.to_string()))?;
                    model
                        .validate_with_context(&self.context)
                        .map_err(Error::Validation)?;
                    return Ok(Some(PartialEvent::Partial(model.into_partial())));
                }
            }
            let mut snapshot = match T::Partial::deserialize(&*value) {
                Ok(snapshot) => snapshot,
                // A custom deserializer can turn an unrepresentable
                // field into a valid partial. Start from its normalized
                // form and project closed children from the source.
                Err(_) => {
                    let mut normalized = value.clone();
                    T::prepare_partial(&mut normalized, Some(path), &self.context)
                        .map_err(Error::Validation)?;
                    let Ok(snapshot) = serde_json::from_value(normalized) else {
                        continue;
                    };
                    snapshot
                }
            };
            T::prepare_projection(value, Some(path), &self.context, T::slot(&mut snapshot))
                .map_err(Error::Validation)?;
            return Ok(Some(PartialEvent::Partial(snapshot)));
        }
        Ok(None)
    }

    fn finish(self) -> Result<Option<Self::Item>, Error> {
        if !self.closed {
            return Err(Error::Incomplete(
                "stream ended before the object was complete".into(),
            ));
        }
        let model = self.schema.parse(&self.json, &self.context)?;
        Ok(Some(PartialEvent::Complete(model)))
    }
}

// Only the final child of a container can still be open. Jiter preserves
// source key order, so the delimiter depth identifies the open branch in
// the parsed prefix, even when an unfinished field name was omitted.
fn open_path(mut value: &JsonValue<'_>, depth: usize) -> Vec<String> {
    let mut path = Vec::new();
    for _ in 1..depth {
        let child = match value {
            JsonValue::Object(object) => object.last().map(|(key, v)| (key.to_string(), v)),
            JsonValue::Array(items) => items.last().map(|v| ((items.len() - 1).to_string(), v)),
            _ => None,
        };
        let Some((key, value_at_key)) = child else {
            break;
        };
        path.push(key);
        value = value_at_key;
    }
    path
}

// Jiter's partial parser returns its own borrowed JSON tree. Only provisional
// snapshots take this path. Final deserialization always uses the original
// text, preserving explicit nulls, numeric precision and duplicate-key checks.
fn serde_value(value: &JsonValue<'_>, out: &mut Value) -> Option<()> {
    *out = match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(b) => Value::Bool(*b),
        JsonValue::Int(n) => (*n).into(),
        JsonValue::BigInt(n) => Value::Number(serde_json::Number::from_i128(n.try_into().ok()?)?),
        JsonValue::Float(f) => Value::Number(serde_json::Number::from_f64(*f)?),
        JsonValue::Str(s) => {
            if let Value::String(old) = out {
                s.as_ref().clone_into(old);
                return Some(());
            }
            Value::String(s.to_string())
        }
        JsonValue::Array(items) => {
            if !out.is_array() {
                *out = Value::Array(Vec::new());
            }
            let array = out.as_array_mut()?;
            array.resize_with(items.len(), || Value::Null);
            for (item, slot) in items.iter().zip(array) {
                serde_value(item, slot)?;
            }
            return Some(());
        }
        JsonValue::Object(items) => {
            // Projection may mutate the tree. Reuse storage only, rewriting every
            // value. Exact key order also rules out stale or duplicate keys.
            if let Value::Object(map) = out {
                if map
                    .keys()
                    .map(String::as_str)
                    .eq(items.iter().map(|(k, _)| k.as_ref()))
                {
                    for ((_, item), slot) in items.iter().zip(map.values_mut()) {
                        serde_value(item, slot)?;
                    }
                    return Some(());
                }
            }
            let mut map = serde_json::Map::new();
            for (key, item) in items.iter() {
                let mut slot = Value::Null;
                serde_value(item, &mut slot)?;
                map.insert(key.to_string(), slot);
            }
            Value::Object(map)
        }
    };
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_depend_only_on_the_current_prefix() {
        let raw = r#"{"tasks":[{"a":null,"b":"雪"},{"b":[],"a":1e2},{"a":{},"a":[true]}]}"#;
        let mut reused = Value::Null;
        let ends = raw.char_indices().map(|(i, _)| i).filter(|&i| i > 0);
        for end in ends.clone().chain(ends.rev()) {
            for mode in [PartialMode::TrailingStrings, PartialMode::On] {
                let parsed =
                    JsonValue::parse_with_config(&raw.as_bytes()[..end], false, mode).unwrap();
                let mut fresh = Value::Null;
                serde_value(&parsed, &mut fresh).unwrap();
                serde_value(&parsed, &mut reused).unwrap();
                assert_eq!(reused, fresh, "byte {end}");
                // A validator is allowed to replace a value in a closed child.
                if let Some(field) = reused.pointer_mut("/tasks/0/b") {
                    *field = Value::Bool(false);
                }
            }
        }
    }

    #[test]
    fn open_path_follows_input_order_and_ignores_braces_in_strings() {
        let cases: &[(&str, &[&str])] = &[
            (r#"{"z":{},"a":{"nested":[],"unfinished"#, &["a"]),
            (r#"{"items":[{"name":"hi"},"#, &["items"]),
            (
                r#"{"items":[{},{"label":{"text":"{[\""#,
                &["items", "1", "label"],
            ),
            (r#"{"items":[{},{"label":{"text":"{[\""}}],"note":"h"#, &[]),
            (r#"{"a.b":[{},[],{"\u0041":{"#, &["a.b", "2", "A"]),
        ];
        for (raw, want) in cases {
            let mut boundaries = Boundaries::default();
            for ch in raw.chars() {
                boundaries.read(ch).unwrap();
            }
            let parsed =
                JsonValue::parse_with_config(raw.as_bytes(), false, PartialMode::TrailingStrings)
                    .unwrap();
            let path = open_path(&parsed, boundaries.depth);
            assert_eq!(&path, want);
        }
    }

    #[test]
    fn fragment_boundaries_cannot_bypass_the_partial_size_limit() {
        let wire = format!(r#" {{"content":"{}"}}"#, "x".repeat(MAX_BUFFER - 15));
        assert_eq!(wire.len(), MAX_BUFFER);
        for cut in [0, 1, MAX_BUFFER / 2, MAX_BUFFER] {
            let mut snapshot = Snapshots::<String>::new(Value::Null);
            snapshot.append(&wire[..cut]).unwrap();
            snapshot.append(&wire[cut..]).unwrap();
            assert!(snapshot.append(" ").is_err());
        }
    }
}
