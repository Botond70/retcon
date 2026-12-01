//! Validated domain types. Anything that reaches the database went through these.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::problem::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Gm,
    Player,
    Admin,
}

impl Role {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "gm" => Some(Self::Gm),
            "player" => Some(Self::Player),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Character,
    Place,
    Faction,
    Event,
    Item,
    Lore,
}

impl Kind {
    pub const ALL: [Kind; 6] = [
        Kind::Character,
        Kind::Place,
        Kind::Faction,
        Kind::Event,
        Kind::Item,
        Kind::Lore,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Character => "character",
            Kind::Place => "place",
            Kind::Faction => "faction",
            Kind::Event => "event",
            Kind::Item => "item",
            Kind::Lore => "lore",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// A typed edge between two entries of the same world, e.g. `member-of` → 12.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relationship {
    #[serde(rename = "type")]
    pub kind: String,
    pub target: i64,
}

/// The versioned content of an entry. Every version stores a full copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryContent {
    pub kind: Kind,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub relationships: Vec<Relationship>,
}

impl EntryContent {
    pub fn from_json(v: Value) -> Result<Self, ApiError> {
        let content: Self = serde_json::from_value(v)
            .map_err(|e| ApiError::Unprocessable(format!("Invalid entry: {e}.")))?;
        content.validate()?;
        Ok(content)
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).expect("entry content serializes")
    }

    fn validate(&self) -> Result<(), ApiError> {
        let bad = |m: &str| Err(ApiError::Unprocessable(m.to_owned()));
        if self.name.trim().is_empty() || self.name.chars().count() > 200 {
            return bad("`name` must be 1–200 characters.");
        }
        if self.summary.chars().count() > 1000 {
            return bad("`summary` must be at most 1000 characters.");
        }
        if self.body.chars().count() > 100_000 {
            return bad("`body` must be at most 100000 characters.");
        }
        if self.relationships.len() > 100 {
            return bad("An entry can have at most 100 relationships.");
        }
        for (i, r) in self.relationships.iter().enumerate() {
            if !is_slug(&r.kind) {
                return bad(
                    "Relationship `type` must be a lowercase slug (a-z, 0-9, '-'), e.g. `member-of`.",
                );
            }
            if self.relationships[..i].contains(r) {
                return bad("Duplicate relationship.");
            }
        }
        Ok(())
    }
}

/// Mutable, unversioned fields of a world.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldContent {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

impl WorldContent {
    pub fn from_json(v: Value) -> Result<Self, ApiError> {
        let c: Self = serde_json::from_value(v)
            .map_err(|e| ApiError::Unprocessable(format!("Invalid world: {e}.")))?;
        if c.name.trim().is_empty() || c.name.chars().count() > 200 {
            return Err(ApiError::Unprocessable("`name` must be 1–200 characters.".into()));
        }
        if c.description.chars().count() > 5000 {
            return Err(ApiError::Unprocessable(
                "`description` must be at most 5000 characters.".into(),
            ));
        }
        Ok(c)
    }
}

fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// RFC 7396 JSON Merge Patch.
pub fn merge_patch(target: &mut Value, patch: &Value) {
    match patch {
        Value::Object(p) => {
            if !target.is_object() {
                *target = Value::Object(Default::default());
            }
            let t = target.as_object_mut().expect("just made an object");
            for (k, v) in p {
                if v.is_null() {
                    t.remove(k);
                } else {
                    merge_patch(t.entry(k.clone()).or_insert(Value::Null), v);
                }
            }
        }
        other => *target = other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merge_patch_rfc7396_examples() {
        let mut t = json!({"a": "b", "c": {"d": "e", "f": "g"}});
        merge_patch(&mut t, &json!({"a": "z", "c": {"f": null}}));
        assert_eq!(t, json!({"a": "z", "c": {"d": "e"}}));

        let mut t = json!({"a": ["b"]});
        merge_patch(&mut t, &json!({"a": "c"}));
        assert_eq!(t, json!({"a": "c"}));

        let mut t = json!(["a", "b"]);
        merge_patch(&mut t, &json!({"a": "b", "c": null}));
        assert_eq!(t, json!({"a": "b"}));
    }

    #[test]
    fn entry_validation() {
        assert!(EntryContent::from_json(json!({"kind": "character", "name": "Veyne"})).is_ok());
        assert!(EntryContent::from_json(json!({"kind": "dragon", "name": "Veyne"})).is_err());
        assert!(EntryContent::from_json(json!({"kind": "place", "name": " "})).is_err());
        assert!(EntryContent::from_json(json!({"kind": "place", "name": "x", "extra": 1})).is_err());
        assert!(
            EntryContent::from_json(json!({"kind": "place", "name": "x",
                "relationships": [{"type": "Bad Type", "target": 1}]}))
            .is_err()
        );
    }
}
