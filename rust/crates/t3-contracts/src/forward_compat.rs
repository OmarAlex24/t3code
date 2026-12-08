//! Forward-compatible field codecs from `packages/contracts/src/baseSchemas.ts`.
//!
//! Each module plugs into serde field attributes so a newer peer's values never fail an older
//! decoder. Pair them with the attributes documented on each module.

use serde::de::{DeserializeOwned, Error as _};
use serde::ser::SerializeMap as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// `ForwardCompatibleOptional(T)`: a value that fails to decode drops the key.
///
/// Use with `#[serde(default, with = "forward_compatible_optional", skip_serializing_if = "Option::is_none")]`.
pub mod forward_compatible_optional {
    use super::{DeserializeOwned, Deserializer, Serialize, Serializer, Value};

    /// Encodes a present value; `None` is skipped by `skip_serializing_if`.
    pub fn serialize<T: Serialize, S: Serializer>(
        value: &Option<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    /// Decodes the raw value as `T`, or `None` when it does not decode.
    pub fn deserialize<'de, T: DeserializeOwned, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<T>, D::Error> {
        let raw = <Value as serde::Deserialize>::deserialize(deserializer)?;
        Ok(serde_json::from_value(raw).ok())
    }
}

/// `OmittedWhenNull(T)`: missing or unknown values decode to `None`, and `None` encodes as absent.
///
/// Same attributes as [`forward_compatible_optional`]; only the TS type differs (`null` vs `undefined`).
pub use forward_compatible_optional as omitted_when_null;

/// `ForwardCompatibleNullable(T)`: the key is required; a value that fails to decode becomes `null`.
///
/// Use with `#[serde(with = "forward_compatible_nullable")]` and no `default`.
pub mod forward_compatible_nullable {
    use super::{DeserializeOwned, Deserializer, Serialize, Serializer, Value};

    /// Encodes the value, or `null` for `None`.
    pub fn serialize<T: Serialize, S: Serializer>(
        value: &Option<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    /// Decodes the raw value as `T`, or `None` when it does not decode.
    pub fn deserialize<'de, T: DeserializeOwned, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<T>, D::Error> {
        let raw = <Value as serde::Deserialize>::deserialize(deserializer)?;
        Ok(serde_json::from_value(raw).ok())
    }
}

/// `ForwardCompatibleArray(T)`: must be an array; elements that fail to decode are dropped.
///
/// Use with `#[serde(with = "forward_compatible_array")]`.
pub mod forward_compatible_array {
    use super::{DeserializeOwned, Deserializer, Serialize, Serializer, Value};

    /// Encodes every element.
    pub fn serialize<T: Serialize, S: Serializer>(
        values: &[T],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        values.serialize(serializer)
    }

    /// Decodes an array, keeping only the elements that decode as `T`.
    pub fn deserialize<'de, T: DeserializeOwned, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<T>, D::Error> {
        let raw = <Vec<Value> as serde::Deserialize>::deserialize(deserializer)?;
        Ok(raw
            .into_iter()
            .filter_map(|value| serde_json::from_value(value).ok())
            .collect())
    }
}

/// `Schema.optionalKey(T)`: the key may be missing, but a present `null` is rejected.
///
/// Use with `#[serde(default, with = "optional_key", skip_serializing_if = "Option::is_none")]`.
pub mod optional_key {
    use super::{Deserialize, Deserializer, Serialize, Serializer};

    /// Encodes a present value; `None` is skipped by `skip_serializing_if`.
    pub fn serialize<T: Serialize, S: Serializer>(
        value: &Option<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    /// Decodes a present key strictly as `T`.
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<T>, D::Error> {
        T::deserialize(deserializer).map(Some)
    }
}

/// `Schema.optional(T)` and `Schema.optionalKey(Schema.NullOr(T))` on the JSON wire: missing stays
/// missing, `null` stays `null`, anything else must decode as `T`.
///
/// Use with `#[serde(default, with = "optional_nullable", skip_serializing_if = "Option::is_none")]`
/// on an `Option<Option<T>>` field.
pub mod optional_nullable {
    use super::{Deserialize, Deserializer, Serialize, Serializer};

    /// Encodes `Some(None)` as `null` and `Some(Some(v))` as `v`.
    pub fn serialize<T: Serialize, S: Serializer>(
        value: &Option<Option<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    /// Keeps a present `null` as `Some(None)`.
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        <Option<T> as serde::Deserialize>::deserialize(deserializer).map(Some)
    }
}

/// A key that may be omitted, explicitly `null`, or a value; each round-trips as it came.
///
/// Use with `#[serde(default, skip_serializing_if = "NullableOptional::is_absent")]`.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum NullableOptional<T> {
    /// The key is missing.
    #[default]
    Absent,
    /// The key is present and `null`.
    Null,
    /// The key carries a value.
    Value(T),
}

impl<T> NullableOptional<T> {
    /// True when the key is missing.
    #[must_use]
    pub fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }

    /// The value, when the key carries one.
    #[must_use]
    pub fn as_option(&self) -> Option<&T> {
        match self {
            Self::Value(value) => Some(value),
            Self::Absent | Self::Null => None,
        }
    }
}

impl<T: Serialize> Serialize for NullableOptional<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Absent | Self::Null => serializer.serialize_unit(),
            Self::Value(value) => value.serialize(serializer),
        }
    }
}

impl<'de, T: serde::de::DeserializeOwned> Deserialize<'de> for NullableOptional<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match <Value as serde::Deserialize>::deserialize(deserializer)? {
            Value::Null => Ok(Self::Null),
            raw => serde_json::from_value(raw)
                .map(Self::Value)
                .map_err(D::Error::custom),
        }
    }
}

/// `Schema.NullOr(T)` as a required key: unlike serde's default for `Option`, a missing key fails.
///
/// Use with `#[serde(with = "required_nullable")]` and no `default`.
pub mod required_nullable {
    use super::{Deserialize, Deserializer, Serialize, Serializer};

    /// Encodes `None` as `null`.
    pub fn serialize<T: Serialize, S: Serializer>(
        value: &Option<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    /// Decodes `null` as `None`; a missing key is a serde "missing field" error.
    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<T>, D::Error> {
        <Option<T> as serde::Deserialize>::deserialize(deserializer)
    }
}

/// Map-only object decoding for generated schemas.
///
/// Serde's derived struct visitor also accepts JSON arrays as positional structs. These helpers
/// decode from an owned JSON object after the caller has rejected every non-object value.
pub mod object_guard {
    use serde::de::{DeserializeOwned, Error as DeError};
    use serde_json::{Map, Value};

    pub type Object = Map<String, Value>;

    /// Returns the object map, rejecting arrays and every other non-object JSON value.
    pub fn object<'de, D>(deserializer: D) -> Result<Object, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match <Value as serde::Deserialize>::deserialize(deserializer)? {
            Value::Object(object) => Ok(object),
            _ => Err(D::Error::custom("expected a JSON object")),
        }
    }

    fn decode<T: DeserializeOwned, E: DeError>(key: &'static str, value: Value) -> Result<T, E> {
        serde_json::from_value(value)
            .map_err(|error| E::custom(format!("invalid field `{key}`: {error}")))
    }

    pub fn required<T: DeserializeOwned, E: DeError>(
        object: &mut Object,
        key: &'static str,
    ) -> Result<T, E> {
        let value = object
            .remove(key)
            .ok_or_else(|| E::custom(format!("missing field `{key}`")))?;
        decode(key, value)
    }

    pub fn optional_key<T: DeserializeOwned, E: DeError>(
        object: &mut Object,
        key: &'static str,
    ) -> Result<Option<T>, E> {
        object
            .remove(key)
            .map_or(Ok(None), |value| decode(key, value).map(Some))
    }

    pub fn nullable_optional<T: DeserializeOwned, E: DeError>(
        object: &mut Object,
        key: &'static str,
    ) -> Result<super::NullableOptional<T>, E> {
        match object.remove(key) {
            None => Ok(super::NullableOptional::Absent),
            Some(Value::Null) => Ok(super::NullableOptional::Null),
            Some(value) => decode::<T, E>(key, value).map(super::NullableOptional::Value),
        }
    }

    fn decode_default_json<T: DeserializeOwned, E: DeError>(
        key: &'static str,
        default_json: &'static str,
    ) -> Result<T, E> {
        serde_json::from_str(default_json)
            .map_err(|error| E::custom(format!("invalid generated default for `{key}`: {error}")))
    }

    pub fn decoding_default<T: DeserializeOwned, E: DeError>(
        object: &mut Object,
        key: &'static str,
        default_json: &'static str,
    ) -> Result<T, E> {
        match object.remove(key) {
            None => decode_default_json(key, default_json),
            Some(value) => decode(key, value),
        }
    }

    pub fn decoding_default_or_null<T: DeserializeOwned, E: DeError>(
        object: &mut Object,
        key: &'static str,
        default_json: &'static str,
    ) -> Result<T, E> {
        match object.remove(key) {
            None | Some(Value::Null) => decode_default_json(key, default_json),
            Some(value) => decode(key, value),
        }
    }

    /// `ForwardCompatibleOptional(T)`: missing or undecodable values become `None`.
    pub fn forward_compatible_optional<T: DeserializeOwned, E: DeError>(
        object: &mut Object,
        key: &'static str,
    ) -> Result<Option<T>, E> {
        Ok(object
            .remove(key)
            .and_then(|value| serde_json::from_value(value).ok()))
    }
}

/// A tagged union whose members carry a string discriminator, for the forward-compatible union codecs.
pub trait TaggedUnion: DeserializeOwned {
    /// The discriminator key, for example `"type"` or `"_tag"`.
    const TAG_KEY: &'static str;
    /// True when this build knows the member with `tag`.
    fn is_known_tag(tag: &str) -> bool;
}

/// Reads a member's discriminator: `Ok(None)` for an unknown tag, an error for a malformed value.
fn read_tag<T: TaggedUnion>(value: &Value) -> Result<Option<&str>, String> {
    let tag = value
        .as_object()
        .and_then(|object| object.get(T::TAG_KEY))
        .and_then(Value::as_str)
        .ok_or_else(|| format!("expected an object with a string `{}`", T::TAG_KEY))?;
    Ok(T::is_known_tag(tag).then_some(tag))
}

/// `ForwardCompatibleUnion`: a known member, or an unknown member kept only by its tag.
///
/// Known tags must decode in full. Unknown members are decode-only: encoding one fails.
#[derive(Debug, Clone, PartialEq)]
pub enum ForwardCompatibleUnion<T> {
    /// A member this build knows.
    Known(T),
    /// A member from a newer peer, identified by its tag.
    Unknown {
        /// The unknown discriminator value.
        tag: String,
    },
}

impl<'de, T: TaggedUnion> Deserialize<'de> for ForwardCompatibleUnion<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <Value as serde::Deserialize>::deserialize(deserializer)?;
        if read_tag::<T>(&raw).map_err(D::Error::custom)?.is_some() {
            return serde_json::from_value(raw)
                .map(Self::Known)
                .map_err(D::Error::custom);
        }
        let tag = raw
            .get(T::TAG_KEY)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(Self::Unknown { tag })
    }
}

impl<T: Serialize> Serialize for ForwardCompatibleUnion<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Known(value) => value.serialize(serializer),
            Self::Unknown { tag } => Err(serde::ser::Error::custom(format!(
                "unknown union member {tag:?} is never sent"
            ))),
        }
    }
}

/// `ForwardCompatibleUnionArray`: unknown members are dropped, known members must decode in full,
/// and an element without a string tag fails the whole array.
///
/// Use with `#[serde(with = "forward_compatible_union_array")]`.
pub mod forward_compatible_union_array {
    use super::{Deserializer, Serialize, Serializer, TaggedUnion, Value, read_tag};
    use serde::de::Error as _;

    /// Encodes every member.
    pub fn serialize<T: Serialize, S: Serializer>(
        values: &[T],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        values.serialize(serializer)
    }

    /// Decodes an array, dropping unknown members.
    pub fn deserialize<'de, T: TaggedUnion, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<T>, D::Error> {
        let raw = <Vec<Value> as serde::Deserialize>::deserialize(deserializer)?;
        let mut out = Vec::with_capacity(raw.len());
        for value in raw {
            if read_tag::<T>(&value).map_err(D::Error::custom)?.is_some() {
                out.push(serde_json::from_value(value).map_err(D::Error::custom)?);
            }
        }
        Ok(out)
    }
}

/// Effect's `Schema.Option` JSON wire form: `{"_tag":"None"}` or
/// `{"_tag":"Some","value":...}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub enum EffectOption<T> {
    /// A present value.
    Some {
        /// The wrapped value.
        value: T,
    },
    /// No value.
    None,
}

/// A JSON object with JavaScript property ordering and typed values.
///
/// JavaScript objects enumerate canonical array-index keys first in ascending numeric order, then
/// every other string key in insertion order. `serde_json`'s ordered map keeps textual input order,
/// so decoding reorders integer-like keys before storing the entries.
#[derive(Debug, Clone, PartialEq)]
pub struct JsRecord<T>(Vec<(String, T)>);

impl<T> JsRecord<T> {
    /// The stored entries in JavaScript enumeration order.
    #[must_use]
    pub fn entries(&self) -> &[(String, T)] {
        &self.0
    }

    /// Builds a record from entries already in JavaScript enumeration order.
    #[must_use]
    pub fn from_entries(entries: Vec<(String, T)>) -> Self {
        Self(entries)
    }

    /// Inserts a key using JavaScript object assignment order: reassigning an existing key keeps
    /// its position while replacing its value, a new array-index key lands in ascending numeric
    /// position before every other key, and any other new key goes last.
    pub fn insert_replacing(&mut self, key: String, value: T) {
        if let Some((_, existing)) = self
            .0
            .iter_mut()
            .find(|(existing_key, _)| *existing_key == key)
        {
            *existing = value;
            return;
        }
        let position = match js_array_index(&key) {
            Some(index) => self
                .0
                .iter()
                .position(|(existing_key, _)| {
                    js_array_index(existing_key).is_none_or(|existing| existing > index)
                })
                .unwrap_or(self.0.len()),
            None => self.0.len(),
        };
        self.0.insert(position, (key, value));
    }
}

fn js_array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    let value = key.parse::<u32>().ok()?;
    (value < u32::MAX && value.to_string() == key).then_some(value)
}

fn js_key_order(
    left: &(usize, String, Value),
    right: &(usize, String, Value),
) -> std::cmp::Ordering {
    match (js_array_index(&left.1), js_array_index(&right.1)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => left.0.cmp(&right.0),
    }
}

impl<T: Serialize> Serialize for JsRecord<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut object = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            object.serialize_entry(key, value)?;
        }
        object.end()
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for JsRecord<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let object = serde_json::Map::<String, Value>::deserialize(deserializer)?;
        let mut entries: Vec<(usize, String, Value)> = object
            .into_iter()
            .enumerate()
            .map(|(index, (key, value))| (index, key, value))
            .collect();
        entries.sort_by(js_key_order);
        let mut out = Vec::with_capacity(entries.len());
        for (_, key, value) in entries {
            out.push((
                key,
                serde_json::from_value(value).map_err(D::Error::custom)?,
            ));
        }
        Ok(Self(out))
    }
}

/// `Schema.Literal(true)`: only `true` decodes; encodes as `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LiteralTrue;

impl Serialize for LiteralTrue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_bool(true)
    }
}

impl<'de> Deserialize<'de> for LiteralTrue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        if bool::deserialize(deserializer)? {
            Ok(Self)
        } else {
            Err(D::Error::custom("expected true"))
        }
    }
}

/// The default for a `withDecodingDefault(false)` boolean field.
#[must_use]
pub fn decoding_default_false() -> bool {
    false
}

/// `Schema.Boolean.pipe(Schema.withDecodingDefault(...))`: a missing or `null` value decodes to
/// the default; any other non-boolean fails.
pub fn deserialize_bool_with_decoding_default<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    #[serde(tag = "kind", rename_all = "lowercase")]
    enum Member {
        A { n: u32 },
        B { s: String },
    }

    impl TaggedUnion for Member {
        const TAG_KEY: &'static str = "kind";
        fn is_known_tag(tag: &str) -> bool {
            matches!(tag, "a" | "b")
        }
    }

    #[derive(Debug, Deserialize, Serialize)]
    struct Probe {
        #[serde(
            default,
            with = "forward_compatible_optional",
            skip_serializing_if = "Option::is_none"
        )]
        optional: Option<u32>,
        #[serde(with = "forward_compatible_nullable")]
        nullable: Option<String>,
        #[serde(with = "forward_compatible_array")]
        array: Vec<u32>,
        #[serde(with = "forward_compatible_union_array")]
        members: Vec<Member>,
    }

    fn roundtrip(input: &str) -> Result<String, serde_json::Error> {
        let probe: Probe = serde_json::from_str(input)?;
        serde_json::to_string(&probe)
    }

    #[test]
    fn unreadable_values_degrade_instead_of_failing() {
        let out = roundtrip(
            r#"{"optional":"x","nullable":5,"array":[1,"x",2],"members":[{"kind":"a","n":1},{"kind":"z"}]}"#,
        )
        .ok();
        assert_eq!(
            out.as_deref(),
            Some(r#"{"nullable":null,"array":[1,2],"members":[{"kind":"a","n":1}]}"#)
        );
    }

    #[test]
    fn required_shapes_still_fail() {
        assert!(roundtrip(r#"{"array":[],"members":[]}"#).is_err());
        assert!(roundtrip(r#"{"nullable":null,"array":{},"members":[]}"#).is_err());
        assert!(roundtrip(r#"{"nullable":null,"array":[],"members":[{"kind":"a"}]}"#).is_err());
        assert!(roundtrip(r#"{"nullable":null,"array":[],"members":[{"other":1}]}"#).is_err());
    }

    #[derive(Debug, Deserialize, Serialize)]
    struct Presence {
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        key: Option<u32>,
        #[serde(
            default,
            with = "optional_nullable",
            skip_serializing_if = "Option::is_none"
        )]
        nullable: Option<Option<u32>>,
        #[serde(with = "required_nullable")]
        required: Option<u32>,
    }

    #[test]
    fn presence_helpers_keep_null_and_missing_apart() {
        let render = |input: &str| {
            serde_json::from_str::<Presence>(input)
                .ok()
                .and_then(|value| serde_json::to_string(&value).ok())
        };
        assert_eq!(
            render(r#"{"required":null}"#).as_deref(),
            Some(r#"{"required":null}"#)
        );
        assert_eq!(
            render(r#"{"nullable":null,"required":1}"#).as_deref(),
            Some(r#"{"nullable":null,"required":1}"#)
        );
        assert_eq!(render(r#"{"key":null,"required":1}"#), None);
        assert_eq!(render(r#"{"key":2}"#), None);
    }

    #[test]
    fn unknown_union_members_decode_but_never_encode() {
        let member: Result<ForwardCompatibleUnion<Member>, _> =
            serde_json::from_str(r#"{"kind":"future","x":1}"#);
        assert!(matches!(&member, Ok(ForwardCompatibleUnion::Unknown { tag }) if tag == "future"));
        if let Ok(member) = member {
            assert!(serde_json::to_string(&member).is_err());
        }
    }

    #[test]
    fn json_numbers_compare_by_numeric_value() {
        assert_ne!(serde_json::json!(1), serde_json::json!(1.0));
        assert_ne!(
            serde_json::from_str::<serde_json::Value>("1").expect("integer parses"),
            serde_json::from_str::<serde_json::Value>("1.0").expect("float parses")
        );
    }

    #[test]
    fn effect_option_f64_round_trips_from_json_text() {
        let decoded: EffectOption<f64> =
            serde_json::from_str(r#"{"_tag":"Some","value":1.25}"#).expect("EffectOption decodes");
        assert_eq!(decoded, EffectOption::Some { value: 1.25 });
        assert_eq!(
            serde_json::to_string(&decoded).expect("EffectOption encodes"),
            r#"{"_tag":"Some","value":1.25}"#
        );
    }

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    #[serde(tag = "type")]
    enum NumericTagged {
        Metric { ratio: f64, count: u32 },
    }

    #[test]
    fn tagged_enum_numeric_fields_round_trip_from_json_text() {
        let decoded: NumericTagged =
            serde_json::from_str(r#"{"type":"Metric","ratio":1.0,"count":3}"#)
                .expect("tagged numeric payload decodes");
        assert_eq!(
            decoded,
            NumericTagged::Metric {
                ratio: 1.0,
                count: 3
            }
        );
        assert_eq!(
            serde_json::to_string(&decoded).expect("tagged numeric payload encodes"),
            r#"{"type":"Metric","ratio":1.0,"count":3}"#
        );
    }

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    struct NumericFields {
        ratio: f64,
        count: u32,
    }

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    struct FlattenedNumeric {
        name: String,
        #[serde(flatten)]
        numeric: NumericFields,
    }

    #[test]
    fn flattened_numeric_fields_round_trip_from_json_text() {
        let decoded: FlattenedNumeric =
            serde_json::from_str(r#"{"name":"probe","ratio":0.5,"count":30}"#)
                .expect("flattened numeric payload decodes");
        assert_eq!(
            decoded,
            FlattenedNumeric {
                name: "probe".to_string(),
                numeric: NumericFields {
                    ratio: 0.5,
                    count: 30
                }
            }
        );
        assert_eq!(
            serde_json::to_string(&decoded).expect("flattened numeric payload encodes"),
            r#"{"name":"probe","ratio":0.5,"count":30}"#
        );
    }
}
