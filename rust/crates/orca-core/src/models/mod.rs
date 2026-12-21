//! Phase 1 RPC wire models matching `src/shared/` contracts and `mobile/rpc-foundation/goldens/`.

pub mod host;
pub mod settings;
pub mod terminal;
pub mod workspace;

use serde::{Deserialize, Deserializer};

/// Distinguishes an omitted JSON key (`None`) from an explicit `null` (`Some(None)`).
pub(crate) fn deserialize_present_nullable<'de, T, D>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}
