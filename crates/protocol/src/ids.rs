use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident, $ctor:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            pub fn new() -> Self {
                Self(Uuid::$ctor())
            }

            pub fn as_bytes(&self) -> &[u8; 16] {
                self.0.as_bytes()
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id_type!(
    /// Immutable random ID of one device. Never derived from the key (ADR 0004).
    DeviceId,
    new_v4
);
id_type!(
    /// Random ID of one owner installation of the bot.
    OwnerId,
    new_v4
);
id_type!(
    /// Time-ordered ID of one command.
    CommandId,
    now_v7
);
id_type!(
    /// Time-ordered ID of one event.
    EventId,
    now_v7
);
id_type!(
    /// Random ID of one pairing code.
    PairingId,
    new_v4
);
