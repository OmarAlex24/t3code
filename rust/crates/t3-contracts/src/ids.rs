//! Branded entity id newtypes over `TrimmedNonEmptyString`.

/// Defines a branded entity id newtype that trims JS whitespace and rejects blank strings.
#[macro_export]
macro_rules! define_entity_id {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
        pub struct $name($crate::base::TrimmedNonEmptyString);

        impl $crate::base::WireString for $name {
            /// Decodes and validates a raw string, trimming JS whitespace.
            fn decode(raw: &str) -> Result<Self, $crate::base::ContractError> {
                Ok($name(
                    <$crate::base::TrimmedNonEmptyString as $crate::base::WireString>::decode(raw)?,
                ))
            }
            /// Encodes an untyped string input the way TS `encodeUnknown` does.
            fn encode_raw(raw: &str) -> Result<String, $crate::base::ContractError> {
                <$crate::base::TrimmedNonEmptyString as $crate::base::WireString>::encode_raw(raw)
            }
            /// The wrapped string value.
            fn as_str(&self) -> &str {
                <$crate::base::TrimmedNonEmptyString as $crate::base::WireString>::as_str(&self.0)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(
                    <$crate::base::TrimmedNonEmptyString as $crate::base::WireString>::as_str(
                        &self.0,
                    ),
                )
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer)
                    .map_err(<D::Error as serde::de::Error>::custom)?;
                <$name as $crate::base::WireString>::decode(&raw)
                    .map_err(<D::Error as serde::de::Error>::custom)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> String {
                <$crate::base::TrimmedNonEmptyString as $crate::base::WireString>::as_str(&value.0)
                    .to_string()
            }
        }

        impl AsRef<str> for $name {
            /// The wrapped string value.
            fn as_ref(&self) -> &str {
                <$crate::base::TrimmedNonEmptyString as $crate::base::WireString>::as_str(&self.0)
            }
        }

        impl std::borrow::Borrow<str> for $name {
            /// The wrapped string value.
            fn borrow(&self) -> &str {
                <$crate::base::TrimmedNonEmptyString as $crate::base::WireString>::as_str(&self.0)
            }
        }

        impl std::str::FromStr for $name {
            /// Decoding errors from the schema transform.
            type Err = $crate::base::ContractError;
            /// Decodes and validates a raw string, trimming JS whitespace.
            fn from_str(raw: &str) -> Result<Self, Self::Err> {
                <$name as $crate::base::WireString>::decode(raw)
            }
        }
    };
}

define_entity_id!(ThreadId);
define_entity_id!(ProjectId);
define_entity_id!(EnvironmentId);
define_entity_id!(CommandId);
define_entity_id!(EventId);
define_entity_id!(MessageId);
define_entity_id!(TurnId);
define_entity_id!(RunId);
define_entity_id!(RunAttemptId);
define_entity_id!(NodeId);
define_entity_id!(GuestShareId);
define_entity_id!(GuestMessageId);
define_entity_id!(AuthSessionId);
define_entity_id!(ProviderItemId);
define_entity_id!(ProviderSessionId);
define_entity_id!(ProviderThreadId);
define_entity_id!(ProviderTurnId);
define_entity_id!(TurnItemId);
define_entity_id!(RuntimeRequestId);
define_entity_id!(ScheduledTaskId);
define_entity_id!(SecretRef);
define_entity_id!(ApprovalRequestId);
define_entity_id!(CheckpointRef);
define_entity_id!(CheckpointId);
define_entity_id!(CheckpointScopeId);
define_entity_id!(ContextHandoffId);
define_entity_id!(ContextTransferId);
define_entity_id!(RawEventId);
define_entity_id!(PlanId);

/// Defines a provider slug newtype: trims JS whitespace, then enforces the slug shape
/// (max 64 chars, `[a-zA-Z][a-zA-Z0-9_-]*`).
macro_rules! provider_slug {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
        pub struct $name(String);

        impl $name {
            /// Decodes a raw string: trim JS whitespace, then the slug checks (max 64 chars, `[a-zA-Z][a-zA-Z0-9_-]*`).
            fn decode_slug(raw: &str) -> Result<Self, $crate::base::ContractError> {
                let trimmed =
                    <$crate::base::TrimmedNonEmptyString as $crate::base::WireString>::decode(raw)?;
                let value =
                    <$crate::base::TrimmedNonEmptyString as $crate::base::WireString>::as_str(
                        &trimmed,
                    );
                let valid = !value.is_empty()
                    && value.len() <= 64
                    && value.as_bytes()[0].is_ascii_alphabetic()
                    && value
                        .as_bytes()
                        .iter()
                        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-');
                if valid {
                    Ok($name(value.to_string()))
                } else {
                    Err($crate::base::ContractError::UnknownLiteral(
                        value.to_string(),
                    ))
                }
            }
        }

        impl AsRef<str> for $name {
            /// The wrapped string value.
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                let raw = <String as serde::Deserialize<'de>>::deserialize(deserializer)
                    .map_err(<D::Error as serde::de::Error>::custom)?;
                Self::decode_slug(&raw).map_err(<D::Error as serde::de::Error>::custom)
            }
        }
    };
}

provider_slug!(ProviderInstanceId);
provider_slug!(ProviderDriverKind);

/// Every entity id name in fixture order.
pub const ENTITY_ID_NAMES: &[&str] = &[
    "ThreadId",
    "ProjectId",
    "EnvironmentId",
    "CommandId",
    "EventId",
    "MessageId",
    "TurnId",
    "RunId",
    "RunAttemptId",
    "NodeId",
    "GuestShareId",
    "GuestMessageId",
    "AuthSessionId",
    "ProviderItemId",
    "ProviderSessionId",
    "ProviderThreadId",
    "ProviderTurnId",
    "TurnItemId",
    "RuntimeRequestId",
    "ScheduledTaskId",
    "SecretRef",
    "ApprovalRequestId",
    "CheckpointRef",
    "CheckpointId",
    "CheckpointScopeId",
    "ContextHandoffId",
    "ContextTransferId",
    "RawEventId",
    "PlanId",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::WireString;

    #[test]
    fn entity_id_trims_and_rejects_blank() {
        let id = ThreadId::decode("  t1  ").unwrap();
        assert_eq!(id.as_str(), "t1");
        assert_eq!(String::from(id.clone()), "t1");
        assert_eq!(id.as_ref(), "t1");
        assert!(ThreadId::decode(" \u{00A0}").is_err());
        assert_eq!(
            serde_json::from_str::<PlanId>("\"  p  \"").unwrap(),
            PlanId::decode("p").unwrap()
        );
        assert!(serde_json::from_str::<PlanId>("\"\"").is_err());
    }

    #[test]
    fn entity_id_borrow_and_from_str() {
        let set: std::collections::HashSet<ThreadId> =
            [ThreadId::decode("  x  ").unwrap()].into_iter().collect();
        assert!(set.contains("x"));
        let id: ThreadId = "  y  ".parse().unwrap();
        assert_eq!(id.as_str(), "y");
        assert_eq!(String::from(id), "y");
        assert!("   ".parse::<ThreadId>().is_err());
    }

    #[test]
    fn entity_id_name_set_matches_constant() {
        assert_eq!(ENTITY_ID_NAMES.len(), 29);
    }
}
