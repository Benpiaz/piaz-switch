//! The event contract, `telemetry/schema.json`, compiled in: which events
//! there are, which fields each may have, and what each field may be. The
//! server checks every batch against the same file.
//!
//! The app shapes what it sends with [`Contract::shape`]: a field the
//! contract does not list, or whose value it does not allow, is dropped; an
//! event it does not list, or one missing a required field, is refused.

use std::sync::OnceLock;

use serde_json::{Map, Value};

/// The contract, as the repository holds it.
pub const SCHEMA_JSON: &str = include_str!("../../../../telemetry/schema.json");

/// Why an event can't be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    UnknownEvent(String),
    /// A required field is missing or its value is not allowed.
    Field(String),
}

pub struct Contract {
    root: Value,
}

/// The compiled-in contract, parsed once.
pub fn contract() -> &'static Contract {
    static CONTRACT: OnceLock<Contract> = OnceLock::new();
    CONTRACT.get_or_init(|| Contract {
        root: serde_json::from_str(SCHEMA_JSON).expect("telemetry/schema.json is valid JSON"),
    })
}

fn empty() -> &'static Map<String, Value> {
    static EMPTY: OnceLock<Map<String, Value>> = OnceLock::new();
    EMPTY.get_or_init(Map::new)
}

impl Contract {
    /// The contract's version; a batch says which one it was made under.
    pub fn version(&self) -> u64 {
        self.root["schemaVersion"].as_u64().unwrap_or(0)
    }

    /// The fields every event has, filled by the app.
    pub fn envelope(&self) -> &Map<String, Value> {
        self.root["envelope"].as_object().unwrap_or_else(|| empty())
    }

    /// The names of all the events.
    pub fn events(&self) -> Vec<&str> {
        self.root["events"]
            .as_object()
            .map(|events| events.keys().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// An event's own fields; an event whose `fields` names another event
    /// has that one's.
    pub fn fields_of(&self, event: &str) -> Option<&Map<String, Value>> {
        let spec = self.root["events"].get(event)?;
        match &spec["fields"] {
            Value::String(other) => self.root["events"][other.as_str()]["fields"].as_object(),
            fields => fields.as_object(),
        }
    }

    /// The names no event may ever have as a field.
    pub fn banned(&self) -> Vec<&str> {
        self.root["banned"]
            .as_array()
            .map(|names| names.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    /// The valid events the contract gives as examples, for tests.
    pub fn examples(&self) -> Vec<&Value> {
        self.root["examples"]
            .as_array()
            .map(|e| e.iter().collect())
            .unwrap_or_default()
    }

    /// The values a field spec's `enum` allows: listed in place, or the name
    /// of a list under `enums`.
    fn allowed<'a>(&'a self, spec: &'a Value) -> Option<Vec<&'a str>> {
        let list = match &spec["enum"] {
            Value::Array(values) => values,
            Value::String(name) => self.root["enums"][name.as_str()].as_array()?,
            _ => return None,
        };
        Some(list.iter().filter_map(Value::as_str).collect())
    }

    /// Whether `value` (not null) is what `spec` allows.
    fn fits(&self, spec: &Value, value: &Value) -> bool {
        match spec["type"].as_str() {
            Some("string") => {
                let Some(text) = value.as_str() else {
                    return false;
                };
                if let Some(allowed) = self.allowed(spec) {
                    return allowed.contains(&text);
                }
                match spec["format"].as_str() {
                    Some(format) => format_fits(format, text),
                    // No field is free text.
                    None => false,
                }
            }
            Some("integer") => {
                let Some(n) = value.as_i64() else {
                    return false;
                };
                let min = spec["min"].as_i64().unwrap_or(i64::MIN);
                let max = spec["max"].as_i64().unwrap_or(i64::MAX);
                let step = spec["step"].as_i64().unwrap_or(1).max(1);
                (min..=max).contains(&n) && n % step == 0
            }
            Some("boolean") => value.is_boolean(),
            _ => false,
        }
    }

    /// Keep what `fields` allows of `props`: an unknown field or an optional
    /// one whose value is not allowed is dropped; a required one missing or
    /// not allowed refuses the event.
    fn keep(
        &self,
        fields: &Map<String, Value>,
        props: &Map<String, Value>,
    ) -> Result<Map<String, Value>, Refused> {
        let mut kept = Map::new();
        for (name, spec) in fields {
            let required = spec["required"].as_bool().unwrap_or(false);
            let nullable = spec["nullable"].as_bool().unwrap_or(false);
            match props.get(name) {
                None | Some(Value::Null) if required => return Err(Refused::Field(name.clone())),
                None => {}
                Some(Value::Null) if nullable => {
                    kept.insert(name.clone(), Value::Null);
                }
                Some(Value::Null) => {}
                Some(value) if self.fits(spec, value) => {
                    kept.insert(name.clone(), value.clone());
                }
                Some(_) if required => return Err(Refused::Field(name.clone())),
                Some(_) => {}
            }
        }
        Ok(kept)
    }

    /// An event's own fields as they may be sent.
    pub fn shape(
        &self,
        event: &str,
        props: &Map<String, Value>,
    ) -> Result<Map<String, Value>, Refused> {
        let fields = self
            .fields_of(event)
            .ok_or_else(|| Refused::UnknownEvent(event.to_owned()))?;
        self.keep(fields, props)
    }

    /// A whole event, envelope and fields, exactly as it would be sent:
    /// strict, as the server checks it. Nothing unknown is allowed.
    pub fn check(&self, event: &Map<String, Value>) -> Result<(), Refused> {
        let name = event
            .get("event")
            .and_then(Value::as_str)
            .ok_or_else(|| Refused::Field("event".into()))?;
        let fields = self
            .fields_of(name)
            .ok_or_else(|| Refused::UnknownEvent(name.to_owned()))?;
        let envelope = self.envelope();
        for key in event.keys() {
            if !envelope.contains_key(key) && !fields.contains_key(key) {
                return Err(Refused::Field(key.clone()));
            }
        }
        let mut own = Map::new();
        let mut around = Map::new();
        for (key, value) in event {
            if envelope.contains_key(key) {
                around.insert(key.clone(), value.clone());
            } else {
                own.insert(key.clone(), value.clone());
            }
        }
        // `event` is only checked against the list of events.
        around.remove("event");
        let mut envelope = envelope.clone();
        envelope.remove("event");
        let kept = self.keep(&envelope, &around)?;
        if kept.len() != around.len() {
            return Err(Refused::Field("envelope".into()));
        }
        let kept = self.keep(fields, &own)?;
        if kept.len() != own.len() {
            let dropped = own.keys().find(|k| !kept.contains_key(*k)).cloned();
            return Err(Refused::Field(dropped.unwrap_or_default()));
        }
        Ok(())
    }
}

fn all(text: &str, ok: impl Fn(u8) -> bool) -> bool {
    text.bytes().all(ok)
}

fn hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

/// The named formats of the contract, written out by hand: the server
/// checks the same names with the regular expressions in the schema, and a
/// test holds both to the schema's `formatExamples`.
pub fn format_fits(format: &str, text: &str) -> bool {
    let bytes = text.as_bytes();
    match format {
        "uuid" => {
            bytes.len() == 36
                && bytes.iter().enumerate().all(|(i, &b)| match i {
                    8 | 13 | 18 | 23 => b == b'-',
                    14 => b == b'4',
                    19 => matches!(b, b'8' | b'9' | b'a' | b'b'),
                    _ => hex(b),
                })
        }
        "installKey" => bytes.len() == 64 && all(text, hex),
        "hour" => {
            bytes.len() == 20
                && bytes.iter().enumerate().all(|(i, &b)| match i {
                    4 | 7 => b == b'-',
                    10 => b == b'T',
                    13 | 16 => b == b':',
                    14 | 15 | 17 | 18 => b == b'0',
                    19 => b == b'Z',
                    _ => b.is_ascii_digit(),
                })
        }
        "semver" => {
            let (core, pre) = match text.split_once('-') {
                Some((core, pre)) => (core, Some(pre)),
                None => (text, None),
            };
            let parts: Vec<&str> = core.split('.').collect();
            parts.len() == 3
                && parts
                    .iter()
                    .all(|p| (1..=4).contains(&p.len()) && all(p, |b| b.is_ascii_digit()))
                && pre.is_none_or(|p| {
                    (1..=20).contains(&p.len())
                        && all(p, |b| b.is_ascii_alphanumeric() || b == b'.')
                })
        }
        "osMajor" => (1..=3).contains(&bytes.len()) && all(text, |b| b.is_ascii_digit()),
        "slug" => {
            (1..=32).contains(&bytes.len())
                && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
                && all(text, |b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-'
                })
        }
        "code" => {
            (2..=40).contains(&bytes.len())
                && bytes[0].is_ascii_lowercase()
                && all(text, |b| b.is_ascii_alphanumeric())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn every_example_in_the_contract_is_a_valid_event() {
        let c = contract();
        assert!(!c.examples().is_empty());
        for example in c.examples() {
            let event = example.as_object().unwrap();
            assert_eq!(c.check(event), Ok(()), "{example}");
        }
    }

    #[test]
    fn every_event_has_an_example() {
        let c = contract();
        let shown: Vec<&str> = c
            .examples()
            .iter()
            .filter_map(|e| e["event"].as_str())
            .collect();
        for event in c.events() {
            assert!(shown.contains(&event), "no example of {event}");
        }
    }

    #[test]
    fn the_formats_written_out_agree_with_the_schemas_examples() {
        let root: Value = serde_json::from_str(SCHEMA_JSON).unwrap();
        let formats = root["formats"].as_object().unwrap();
        for (format, examples) in root["formatExamples"].as_object().unwrap() {
            assert!(
                formats.contains_key(format),
                "{format} has examples but no pattern"
            );
            for valid in examples["valid"].as_array().unwrap() {
                assert!(
                    format_fits(format, valid.as_str().unwrap()),
                    "{format}: {valid}"
                );
            }
            for invalid in examples["invalid"].as_array().unwrap() {
                assert!(
                    !format_fits(format, invalid.as_str().unwrap()),
                    "{format}: {invalid}"
                );
            }
        }
        for format in formats.keys() {
            assert!(
                root["formatExamples"].get(format).is_some(),
                "{format} has no examples"
            );
        }
    }

    #[test]
    fn no_event_has_a_banned_field_and_every_string_is_closed() {
        let c = contract();
        let banned = c.banned();
        for event in c.events() {
            for (name, spec) in c.fields_of(event).unwrap() {
                assert!(!banned.contains(&name.as_str()), "{event}.{name} is banned");
                if spec["type"] == "string" {
                    assert!(
                        spec.get("enum").is_some() || spec.get("format").is_some(),
                        "{event}.{name} would be free text"
                    );
                }
            }
        }
    }

    #[test]
    fn shaping_drops_unknown_and_bad_optional_fields_and_refuses_bad_required_ones() {
        let c = contract();
        let props = obj(json!({
            "provider": "claude-code",
            "by": "auto",
            "atPercent": 92,
            "window": "5h",
            "outcome": "done",
            "email": "ben@x.com",
            "account": "work"
        }));
        let shaped = c.shape("account.switched", &props).unwrap();
        assert_eq!(
            Value::Object(shaped),
            json!({"provider": "claude-code", "by": "auto", "window": "5h", "outcome": "done"})
        );
        let bad = obj(json!({"provider": "github", "by": "auto", "outcome": "done"}));
        assert_eq!(
            c.shape("account.switched", &bad),
            Err(Refused::Field("provider".into()))
        );
        assert_eq!(
            c.shape("account.hacked", &Map::new()),
            Err(Refused::UnknownEvent("account.hacked".into()))
        );
    }

    #[test]
    fn a_heartbeat_has_the_fields_of_a_start() {
        let c = contract();
        assert_eq!(c.fields_of("app.heartbeat"), c.fields_of("app.started"));
    }

    #[test]
    fn checking_refuses_anything_unknown_or_out_of_range() {
        let c = contract();
        let mut event = c.examples()[0].as_object().unwrap().clone();
        assert_eq!(c.check(&event), Ok(()));
        event.insert("machine".into(), json!("ben-pc"));
        assert!(c.check(&event).is_err());
        let mut snapshot = c
            .examples()
            .into_iter()
            .find(|e| e["event"] == "quota.snapshot")
            .unwrap()
            .as_object()
            .unwrap()
            .clone();
        snapshot.insert("fiveHour".into(), json!(47));
        assert_eq!(c.check(&snapshot), Err(Refused::Field("fiveHour".into())));
    }
}
