//! A small JSON value, so tool schemas and MCP frames have a type without `serde_json`.
use alloc::{string::String, vec::Vec};
use core::fmt;
use serde::{
    de::{MapAccess, SeqAccess, Visitor},
    ser::{SerializeMap, SerializeSeq},
    Deserialize, Deserializer, Serialize, Serializer,
};

/// Object keys keep their order.
#[derive(Clone, Default, PartialEq)]
pub enum AgentJson {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    List(Vec<AgentJson>),
    Object(Vec<(String, AgentJson)>),
}

impl AgentJson {
    pub fn text(value: impl Into<String>) -> Self {
        Self::Text(value.into())
    }

    pub fn object<K: Into<String>>(fields: impl IntoIterator<Item = (K, AgentJson)>) -> Self {
        Self::Object(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    pub fn list(items: impl IntoIterator<Item = AgentJson>) -> Self {
        Self::List(items.into_iter().collect())
    }

    pub fn get(&self, key: &str) -> Option<&AgentJson> {
        match self {
            Self::Object(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }
}

impl From<&str> for AgentJson {
    fn from(value: &str) -> Self {
        Self::Text(value.into())
    }
}

impl From<bool> for AgentJson {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for AgentJson {
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

/// Values may hold document text, so only the shape is shown.
impl fmt::Debug for AgentJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Null => "AgentJson::Null",
            Self::Bool(_) => "AgentJson::Bool",
            Self::Int(_) | Self::Float(_) => "AgentJson::Number",
            Self::Text(_) => "AgentJson::Text([REDACTED])",
            Self::List(_) => "AgentJson::List([REDACTED])",
            Self::Object(_) => "AgentJson::Object([REDACTED])",
        })
    }
}

impl Serialize for AgentJson {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Int(value) => serializer.serialize_i64(*value),
            Self::Float(value) => serializer.serialize_f64(*value),
            Self::Text(value) => serializer.serialize_str(value),
            Self::List(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Self::Object(fields) => {
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                for (key, value) in fields {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = AgentJson;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<AgentJson, E> {
        Ok(AgentJson::Null)
    }

    fn visit_none<E>(self) -> Result<AgentJson, E> {
        Ok(AgentJson::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<AgentJson, D::Error> {
        AgentJson::deserialize(deserializer)
    }

    fn visit_bool<E>(self, value: bool) -> Result<AgentJson, E> {
        Ok(AgentJson::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<AgentJson, E> {
        Ok(AgentJson::Int(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<AgentJson, E> {
        Ok(i64::try_from(value).map_or(AgentJson::Float(value as f64), AgentJson::Int))
    }

    fn visit_f64<E>(self, value: f64) -> Result<AgentJson, E> {
        Ok(AgentJson::Float(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<AgentJson, E> {
        Ok(AgentJson::Text(value.into()))
    }

    fn visit_string<E>(self, value: String) -> Result<AgentJson, E> {
        Ok(AgentJson::Text(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<AgentJson, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(AgentJson::List(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<AgentJson, A::Error> {
        let mut fields = Vec::new();
        while let Some(field) = map.next_entry()? {
            fields.push(field);
        }
        Ok(AgentJson::Object(fields))
    }
}

impl<'de> Deserialize<'de> for AgentJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}
