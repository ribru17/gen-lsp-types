//! Deserialize the provider union in one pass. A standalone options struct
//! can still use its ordinary flattened representation.

use serde::{Deserialize, de};

/// An extension called `id` on plain options is not a registration ID.
/// Validate it only after we have seen the entire object.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum RegistrationId {
    Text(String),
    Other(de::IgnoredAny),
}

pub fn registration_id<E: de::Error>(value: Option<RegistrationId>) -> Result<Option<String>, E> {
    match value {
        Some(RegistrationId::Text(id)) => Ok(Some(id)),
        Some(RegistrationId::Other(_)) => Err(E::custom("expected a string registration id")),
        None => Ok(None),
    }
}

// The generator supplies the direct fields of the options and the exact
// mixins in the metamodel. Only a map or, when declared, a bool is valid.
macro_rules! provider {
    ($provider:ident, $options:ident, $registration:ident { $base:ident $(, $id:ident)? },
        { $($field:ident: $ty:ty),* $(,)? } $(, $boolean:ident)? $(,)?) => {
        impl<'de> serde::Deserialize<'de> for $provider {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(serde::Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Fields {
                    // None = omitted, Some(None) = explicit null.
                    #[serde(default, deserialize_with = "crate::json_rpc::deserialize_some")]
                    document_selector: Option<Option<$crate::DocumentSelector>>,
                    $(#[serde(rename = "id")]
                    $id: Option<$crate::provider::RegistrationId>,)?
                    work_done_progress: Option<bool>,
                    $($field: $ty,)*
                }

                struct Visitor;
                impl<'de> serde::de::Visitor<'de> for Visitor {
                    type Value = $provider;

                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str(stringify!($provider))
                    }

                    $(fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                        Ok($provider::$boolean(value))
                    })?

                    fn visit_map<M: serde::de::MapAccess<'de>>(self, map: M) -> Result<Self::Value, M::Error> {
                        let fields: Fields = serde::Deserialize::deserialize(
                            serde::de::value::MapAccessDeserializer::new(map)
                        )?;
                        let options = $options {
                            work_done_progress_options: $crate::WorkDoneProgressOptions {
                                work_done_progress: fields.work_done_progress,
                            },
                            $($field: fields.$field,)*
                        };
                        let Some(document_selector) = fields.document_selector else {
                            return Ok($provider::from(options));
                        };
                        Ok($provider::from($registration {
                            text_document_registration_options: $crate::TextDocumentRegistrationOptions {
                                document_selector,
                            },
                            $($id: $crate::StaticRegistrationOptions {
                                id: $crate::provider::registration_id(fields.$id)?,
                            },)?
                            $base: options,
                        }))
                    }
                }
                deserializer.deserialize_any(Visitor)
            }
        }
    };
}

pub(crate) use provider;
