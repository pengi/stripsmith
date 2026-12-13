//! Serde support for keys that hold a plain number in their fixed case and
//! an object with `mode` otherwise, e.g. `12` or `{"mode": "hug", "max": 20}`.

use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::value::{F64Deserializer, I64Deserializer, MapAccessDeserializer, U64Deserializer};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Wire form of a number-or-object key: `N` for the plain number, `T` for
/// the object.
#[derive(Debug, Clone, Copy)]
pub(crate) enum NumberOr<N, T> {
    Number(N),
    Object(T),
}

impl<N: Serialize, T: Serialize> Serialize for NumberOr<N, T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            NumberOr::Number(n) => n.serialize(s),
            NumberOr::Object(o) => o.serialize(s),
        }
    }
}

impl<'de, N: Deserialize<'de>, T: Deserialize<'de>> Deserialize<'de> for NumberOr<N, T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<N, T>(PhantomData<(N, T)>);

        impl<'de, N: Deserialize<'de>, T: Deserialize<'de>> Visitor<'de> for V<N, T> {
            type Value = NumberOr<N, T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a number or an object with `mode`")
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                N::deserialize(U64Deserializer::<E>::new(v)).map(NumberOr::Number)
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                N::deserialize(I64Deserializer::<E>::new(v)).map(NumberOr::Number)
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                N::deserialize(F64Deserializer::<E>::new(v)).map(NumberOr::Number)
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(NumberOr::Object)
            }
        }

        d.deserialize_any(V(PhantomData))
    }
}

impl<N: JsonSchema, T: JsonSchema> JsonSchema for NumberOr<N, T> {
    fn schema_name() -> Cow<'static, str> {
        format!("NumberOr_{}_{}", N::schema_name(), T::schema_name()).into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(g: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "anyOf": [g.subschema_for::<N>(), g.subschema_for::<T>()]
        })
    }
}

/// Implements [`JsonSchema`] for `$ty` as the schema of its wire form
/// `$repr`, described by `$doc`.
macro_rules! number_or_schema {
    ($ty:ty, $repr:ty, $doc:expr) => {
        impl schemars::JsonSchema for $ty {
            fn schema_name() -> std::borrow::Cow<'static, str> {
                stringify!($ty).into()
            }

            fn json_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
                let mut s = <$repr as schemars::JsonSchema>::json_schema(g);
                s.insert("description".to_owned(), $doc.into());
                s
            }
        }
    };
}

pub(crate) use number_or_schema;
