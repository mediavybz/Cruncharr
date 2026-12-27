//! Settings values as written text. YAML files and API requests both arrive here, and each value
//! is converted when the setting's own type is known. A password such as `0123` therefore stays
//! text even though it is written without quotes, and `"8989"` still works as a port.

use serde::de::value::{MapDeserializer, SeqDeserializer, StringDeserializer};
use serde::de::{self, IntoDeserializer, Visitor};
use serde::forward_to_deserialize_any;
use serde_json::Value;
use yaml_rust2::parser::{Event, MarkedEventReceiver, Parser};
use yaml_rust2::scanner::{Marker, TScalarStyle};

type Error = serde_json::Error;

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Null,
    Text(String),
    List(Vec<Node>),
    Map(Vec<(String, Node)>),
}

impl Node {
    pub fn parse_yaml(source: &str) -> Result<Self, String> {
        let mut builder = TreeBuilder::default();
        Parser::new_from_str(source)
            .load(&mut builder, false)
            .map_err(|e| e.to_string())?;
        match builder.unsupported {
            Some(problem) => Err(problem),
            None => Ok(builder.root.unwrap_or(Node::Null)),
        }
    }
}

impl From<&Value> for Node {
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => Node::Null,
            Value::String(text) => Node::Text(text.clone()),
            Value::Bool(_) | Value::Number(_) => Node::Text(value.to_string()),
            Value::Array(items) => Node::List(items.iter().map(Node::from).collect()),
            Value::Object(map) => {
                Node::Map(map.iter().map(|(k, v)| (k.clone(), v.into())).collect())
            }
        }
    }
}

enum Open {
    List(Vec<Node>),
    Map(Vec<(String, Node)>, Option<String>),
}

#[derive(Default)]
struct TreeBuilder {
    open: Vec<Open>,
    root: Option<Node>,
    unsupported: Option<String>,
}

impl TreeBuilder {
    fn add(&mut self, node: Node) {
        match self.open.last_mut() {
            None => self.root = Some(node),
            Some(Open::List(items)) => items.push(node),
            Some(Open::Map(entries, key)) => match key.take() {
                Some(name) => entries.push((name, node)),
                None => {
                    *key = Some(match node {
                        Node::Text(text) => text,
                        _ => String::new(),
                    })
                }
            },
        }
    }
}

impl MarkedEventReceiver for TreeBuilder {
    fn on_event(&mut self, event: Event, mark: Marker) {
        match event {
            Event::Scalar(text, style, ..) => {
                let empty = style == TScalarStyle::Plain
                    && matches!(text.as_str(), "" | "~" | "null" | "Null" | "NULL");
                self.add(if empty { Node::Null } else { Node::Text(text) });
            }
            Event::SequenceStart(..) => self.open.push(Open::List(Vec::new())),
            Event::MappingStart(..) => self.open.push(Open::Map(Vec::new(), None)),
            Event::SequenceEnd | Event::MappingEnd => match self.open.pop() {
                Some(Open::List(items)) => self.add(Node::List(items)),
                Some(Open::Map(entries, _)) => self.add(Node::Map(entries)),
                None => {}
            },
            Event::Alias(_) => {
                self.unsupported = Some(format!(
                    "YAML aliases are not supported (line {})",
                    mark.line()
                ));
            }
            _ => {}
        }
    }
}

impl<'de> IntoDeserializer<'de, Error> for Node {
    type Deserializer = Self;
    fn into_deserializer(self) -> Self {
        self
    }
}

fn parse_bool(text: &str) -> Option<bool> {
    match text.to_ascii_lowercase().as_str() {
        "true" | "yes" | "y" | "on" => Some(true),
        "false" | "no" | "n" | "off" => Some(false),
        _ => None,
    }
}

macro_rules! parsed {
    ($($method:ident $visit:ident $type:ty),+ $(,)?) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            match &self {
                Node::Text(text) => match text.trim().parse::<$type>() {
                    Ok(number) => visitor.$visit(number),
                    Err(_) => Err(de::Error::invalid_value(de::Unexpected::Str(text), &visitor)),
                },
                _ => self.deserialize_any(visitor),
            }
        }
    )+};
}

impl<'de> de::Deserializer<'de> for Node {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self {
            Node::Null => visitor.visit_unit(),
            Node::Text(text) => visitor.visit_string(text),
            Node::List(items) => SeqDeserializer::new(items.into_iter()).deserialize_any(visitor),
            Node::Map(entries) => {
                MapDeserializer::new(entries.into_iter()).deserialize_any(visitor)
            }
        }
    }

    parsed! {
        deserialize_i8 visit_i64 i64, deserialize_i16 visit_i64 i64,
        deserialize_i32 visit_i64 i64, deserialize_i64 visit_i64 i64,
        deserialize_u8 visit_u64 u64, deserialize_u16 visit_u64 u64,
        deserialize_u32 visit_u64 u64, deserialize_u64 visit_u64 u64,
        deserialize_f32 visit_f64 f64, deserialize_f64 visit_f64 f64,
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match &self {
            Node::Text(text) => match parse_bool(text.trim()) {
                Some(value) => visitor.visit_bool(value),
                None => Err(de::Error::invalid_value(
                    de::Unexpected::Str(text),
                    &visitor,
                )),
            },
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_string(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self {
            Node::Null => visitor.visit_string(String::new()),
            other => other.deserialize_any(visitor),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self {
            Node::Null => visitor.visit_none(),
            other => visitor.visit_some(other),
        }
    }

    /// Sections skip settings without a value, so an empty `download:` keeps its defaults.
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let entries = match self {
            Node::Null => Vec::new(),
            Node::Map(entries) => entries,
            other => return other.deserialize_any(visitor),
        };
        let present = entries
            .into_iter()
            .filter(|(_, value)| *value != Node::Null);
        MapDeserializer::new(present).deserialize_any(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        match self {
            Node::Text(text) => {
                let text: StringDeserializer<Error> = text.into_deserializer();
                text.deserialize_enum(name, variants, visitor)
            }
            other => other.deserialize_any(visitor),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    forward_to_deserialize_any! {
        i128 u128 char bytes byte_buf unit unit_struct seq tuple tuple_struct map identifier ignored_any
    }
}

/// Writes a settings tree as YAML. Text is always quoted, so no reader can mistake it for a
/// number or a yes/no value.
pub fn to_yaml(settings: &Value) -> String {
    let mut out = String::new();
    write_entries(settings, 0, &mut out);
    out
}

fn write_entries(value: &Value, indent: usize, out: &mut String) {
    let Value::Object(entries) = value else {
        return;
    };
    for (key, value) in entries {
        out.push_str(&" ".repeat(indent));
        // Setting names are plain words, but webhook header names come from the user.
        if key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !key.is_empty() {
            out.push_str(key);
        } else {
            out.push_str(&quoted(key));
        }
        out.push(':');
        match value {
            Value::Object(map) if !map.is_empty() => {
                out.push('\n');
                write_entries(value, indent + 2, out);
            }
            Value::Object(_) => out.push_str(" {}\n"),
            Value::Array(items) if items.is_empty() => out.push_str(" []\n"),
            Value::Array(items) => {
                out.push('\n');
                for item in items {
                    out.push_str(&" ".repeat(indent));
                    out.push_str("- ");
                    out.push_str(&scalar(item));
                    out.push('\n');
                }
            }
            Value::Null => out.push('\n'),
            other => {
                out.push(' ');
                out.push_str(&scalar(other));
                out.push('\n');
            }
        }
    }
}

fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => quoted(text),
        other => other.to_string(),
    }
}

/// JSON string syntax is also valid double-quoted YAML.
fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, Deserialize, PartialEq, Default)]
    #[serde(default)]
    struct Sample {
        name: String,
        port: i32,
        enabled: bool,
        ratio: f64,
        note: Option<String>,
        tags: Vec<String>,
    }

    fn read(source: &str) -> Result<Sample, String> {
        Sample::deserialize(Node::parse_yaml(source)?).map_err(|e| e.to_string())
    }

    #[test]
    fn values_follow_the_type_of_the_setting() {
        let sample = read(
            "name: 0123\nport: '8989'\nenabled: Yes\nratio: 1\nnote: true\ntags:\n- on\n- 5\n",
        );
        assert_eq!(
            sample.unwrap(),
            Sample {
                name: "0123".into(),
                port: 8989,
                enabled: true,
                ratio: 1.0,
                note: Some("true".into()),
                tags: vec!["on".into(), "5".into()],
            }
        );
    }

    #[test]
    fn empty_values_keep_defaults_and_quoted_empty_text_is_text() {
        assert_eq!(
            read("name:\nport: ~\nnote: ''\n").unwrap().note,
            Some(String::new())
        );
        assert_eq!(read("").unwrap(), Sample::default());
    }

    #[test]
    fn wrong_values_and_broken_files_are_errors() {
        assert!(read("port: many\n").is_err());
        assert!(read("enabled: maybe\n").is_err());
        assert!(read("tags: [en-US\n").is_err());
        assert!(read("name: &a x\nnote: *a\n").is_err());
    }

    #[test]
    fn written_yaml_reads_back_unchanged() {
        let settings = json!({
            "text": "yes", "number_like": "0123", "tricky": "a: \"b\" # c\n\u{e9}\u{1f600}\\",
            "none": null, "list": ["1", "none"], "empty": [], "map": {},
            "section": {"X-Api-Key": "k", "count": 3, "ratio": 0.5, "on": false}
        });
        let expected = Node::from(&settings);
        assert_eq!(Node::parse_yaml(&to_yaml(&settings)).unwrap(), expected);
    }
}
