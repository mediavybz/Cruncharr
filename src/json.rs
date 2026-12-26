//! Reads JSON the way existing clients and state files write it: property names may start with a
//! capital letter, and numbers or yes/no values may arrive as text.

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::config::Node;

pub fn from_slice<T: DeserializeOwned>(source: &[u8]) -> serde_json::Result<T> {
    let source = source.strip_prefix(b"\xef\xbb\xbf").unwrap_or(source);
    from_value(serde_json::from_slice(source)?)
}

pub fn from_value<T: DeserializeOwned>(value: Value) -> serde_json::Result<T> {
    T::deserialize(Node::from(&with_lower_names(value)))
}

/// Reads the answer of another service. A field without a value counts as missing.
pub fn from_answer<T: DeserializeOwned>(text: &str) -> serde_json::Result<T> {
    let mut value = serde_json::from_str(text)?;
    remove_nulls(&mut value);
    serde_json::from_value(value)
}

pub fn remove_nulls(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(remove_nulls),
        Value::Object(map) => {
            map.retain(|_, value| !value.is_null());
            map.values_mut().for_each(remove_nulls);
        }
        _ => {}
    }
}

/// `SeriesId` becomes `seriesId`. Codes used as names, such as `ja-JP` or `G4PH0WXVJ`, stay as
/// they are.
fn with_lower_names(value: Value) -> Value {
    match value {
        Value::Array(items) => items.into_iter().map(with_lower_names).collect(),
        Value::Object(map) => {
            let lowered: Map<_, _> = map
                .into_iter()
                .map(|(name, value)| (lower_first(name), with_lower_names(value)))
                .collect();
            Value::Object(lowered)
        }
        other => other,
    }
}

fn lower_first(name: String) -> String {
    let mut letters = name.chars();
    let first = letters.next().filter(char::is_ascii_uppercase);
    let second_is_small = letters.next().is_some_and(|c| c.is_ascii_lowercase());
    match first {
        Some(first) if second_is_small => {
            format!("{}{}", first.to_ascii_lowercase(), &name[1..])
        }
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn property_names_are_lowered_but_codes_are_not() {
        let value = json!({"SeriesId": {"G4PH0WXVJ": 1, "ja-JP": [{"IsNew": true}]}});
        let expected = json!({"seriesId": {"G4PH0WXVJ": 1, "ja-JP": [{"isNew": true}]}});
        assert_eq!(with_lower_names(value), expected);
    }
}
