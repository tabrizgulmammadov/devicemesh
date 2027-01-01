use crate::envelope::FromDevice;
use crate::{CommandId, DeviceId, EventId, KeyRotation, OwnerId, PairingId};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Network addresses that one agent discovered.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Addresses {
    pub public_ipv4: Option<Ipv4Addr>,
    pub public_ipv6: Option<Ipv6Addr>,
    pub local: Vec<IpAddr>,
    pub vpn: Vec<IpAddr>,
    /// UDP port of the agent iroh endpoint, if fixed.
    pub port: Option<u16>,
    pub discovered_at: u64,
}

/// `SECURITY` kind: `state.json` and its backup were both damaged, so the agent started with an
/// empty state. The Device ID and the key are unchanged.
pub const SECURITY_STATE_RESET: &str = "state_reset";

/// `RECOVERED` reason: the agent started again on the same boot without a clean stop.
pub const RECOVERED_AGENT_CRASH: &str = "agent_crash";
/// `RECOVERED` reason: no STUN server gave a public IPv4 for at least 30 minutes.
pub const RECOVERED_NETWORK_OUTAGE: &str = "network_outage";
/// `RECOVERED` reason: a journal of the agent was damaged before its last line. The agent moved
/// it aside, kept its good records and went on; `journals` names which (agents from 1.10.1).
pub const RECOVERED_JOURNAL_DAMAGED: &str = "journal_damaged";
/// In `RECOVERED.journals`: the command journal, `ops.jsonl`.
pub const JOURNAL_OPS: &str = "ops";
/// In `RECOVERED.journals`: the event queue, `outbox.jsonl`.
pub const JOURNAL_OUTBOX: &str = "outbox";

/// An event that an agent sends to the bot (`Ask::Event`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub owner_id: OwnerId,
    pub device_id: DeviceId,
    pub event_id: EventId,
    pub seq: u64,
    pub boot_id: String,
    pub created_at: u64,
    pub agent_version: String,
    #[serde(flatten)]
    pub data: EventData,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "event_type",
    content = "data",
    rename_all = "SCREAMING_SNAKE_CASE"
)]
pub enum EventData {
    Boot {
        boot_time: u64,
        addresses: Addresses,
        recovered: Vec<OpResult>,
    },
    Recovered {
        reason: String,
        outage_ms: u64,
        addresses: Addresses,
        recovered: Vec<OpResult>,
        /// [`JOURNAL_OPS`] or [`JOURNAL_OUTBOX`] with [`RECOVERED_JOURNAL_DAMAGED`]. Empty from
        /// agents before 1.10.1 and for the other reasons; an older bot ignores the field.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        journals: Vec<String>,
    },
    IpChanged {
        addresses: Addresses,
    },
    VpnChanged {
        vpn: Vec<IpAddr>,
    },
    AgentUpdated {
        old_version: String,
        new_version: String,
    },
    /// `kind` is [`SECURITY_STATE_RESET`] or a kind that a newer agent knows.
    Security {
        kind: String,
        count: u32,
    },
    OperationResult {
        results: Vec<OpResult>,
    },
    /// The device key changed (ADR 0019). Signed by the old key.
    KeyRotated {
        rotation: KeyRotation,
    },
}

impl EventData {
    /// Value for the `X-DeviceMesh-Event-Type` header and the subject tag.
    pub fn type_name(&self) -> &'static str {
        match self {
            EventData::Boot { .. } => "BOOT",
            EventData::Recovered { .. } => "RECOVERED",
            EventData::IpChanged { .. } => "IP_CHANGED",
            EventData::VpnChanged { .. } => "VPN_CHANGED",
            EventData::AgentUpdated { .. } => "AGENT_UPDATED",
            EventData::Security { .. } => "SECURITY",
            EventData::OperationResult { .. } => "OPERATION_RESULT",
            EventData::KeyRotated { .. } => "KEY_ROTATED",
        }
    }

    /// A newer unsent event of a replaceable type replaces an older one in the
    /// outbox (docs/EMAIL_INTEGRATION.md). Takes the `type_name`.
    pub fn is_replaceable_type(event_type: &str) -> bool {
        matches!(event_type, "IP_CHANGED" | "VPN_CHANGED")
    }
}

impl FromDevice for Event {
    fn device_id(&self) -> DeviceId {
        self.device_id
    }
}

/// First signed message of a device that wants to pair (ADR 0004).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequest {
    pub pairing_id: PairingId,
    pub owner_id: OwnerId,
    pub device_id: DeviceId,
    /// Device public key, base64url. The envelope signer must equal it.
    pub device_public_key: String,
    pub alias: String,
    pub os: String,
    pub os_version: String,
    pub agent_version: String,
    pub addresses: Addresses,
    pub created_at: u64,
    /// HMAC-SHA256 from [`crate::pair_mac`], base64url.
    pub mac: String,
}

/// The fixed list of operations in the MVP. Anything else fails to parse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Status,
    Uptime,
    NetDiag,
    PublicIp,
    Restart,
    Shutdown,
    /// Replace the device key (ADR 0019). An older agent fails to parse it and closes the connection.
    RotateKey,
    /// Install this signed release (ADR 0024). An older agent fails to parse it and closes the connection.
    Update(devicemesh_release::Version),
    /// Let one viewer open one desktop session (ADR 0026). An older agent fails to parse it and
    /// closes the connection.
    DesktopGrant(crate::DesktopGrant),
    /// End the running desktop session and drop unused grants (ADR 0026).
    DesktopStop,
    /// Set (`Some`) or clear (`None`) the device's relay URL (ADR 0032). An older agent fails to
    /// parse it and closes the connection.
    SetRelay(Option<crate::RelayText>),
    /// Forget this pairing: the agent deletes its identity and stops serving. An older agent fails
    /// to parse it and closes the connection.
    Unpair,
    /// Save this file in the Downloads folder of the user at the device's screen. The bytes
    /// follow on a QUIC stream of the same connection. An older agent fails to parse it and
    /// closes the connection.
    FilePut(crate::FileOffer),
    /// List the files in the Downloads folder of the user at the screen ([`crate::FileEntry`] as
    /// JSON in the output). An older agent fails to parse it and closes the connection.
    FileList,
    /// Send this file from that Downloads folder: the bytes come on a QUIC stream from the agent,
    /// and the output is `sent <size> <sha256 hex>`. An older agent fails to parse it.
    FileGet(crate::FileName),
    /// Take one file from this sender on [`crate::PEER_FILE_ALPN`] (device to device). An older
    /// agent fails to parse it and closes the connection.
    FileGrant(crate::FileGrant),
    /// Send this file from the Downloads folder straight to another device of the owner, which
    /// holds a [`crate::FileGrant`] for this device. An older agent fails to parse it.
    FileSendTo(crate::FileSendTo),
    /// Take one picture of the screen through the desktop helper, with the same consent as a
    /// view-only remote desktop session: the primary monitor of the console session, else of the
    /// first session. The helper's `Screen` and `Frame` bodies of that one picture come on a QUIC
    /// stream from the agent, and the output is `shot <width> <height> <size> <sha256 hex>`.
    /// Agents before 1.9.0 fail to parse it and close the connection.
    Screenshot,
    /// [`Op::Screenshot`] of the screen that the owner picked from the `Hello`'s listed screens:
    /// one monitor, or all monitors of the session as one picture laid out as on the desktop.
    /// The output is the same. Agents before 1.10.0 fail to parse it and close the connection.
    ScreenshotOf(crate::ShotPick),
    /// List one page of one of the user's folders ([`crate::Folder`]): [`crate::FilePage`] as
    /// JSON in the output. Agents before 1.9.0 fail to parse it and close the connection.
    FileListIn(crate::FolderPage),
    /// Send this file from that folder, like [`Op::FileGet`]. Agents before 1.9.0 fail to parse it.
    FileGetIn(crate::FolderFile),
    /// List the owner's ready actions in the device's `config.toml` ([`crate::ActionListing`] as
    /// JSON in the output). Agents before 1.9.0 fail to parse it and close the connection.
    ActionList,
    /// Run the ready action of this name from the device's `config.toml`: the program and the
    /// arguments that the entry names, without a shell, within the entry's time. The output is
    /// `exit 0`, a newline and the end of what the program wrote; a failure's reason starts with
    /// `exit <code>`, `signal <n>` or `timeout <seconds>` the same way, or says why it did not
    /// start. Agents before 1.9.0 fail to parse it and close the connection.
    RunAction(crate::ActionName),
    /// Send the whole output of the last run of this ready action, `run_id` as in its result
    /// ([`OpResult::run_id`]): the text comes on a QUIC stream from the agent, UTF-8, and the
    /// output is `sent <size> <sha256 hex>`, as [`Op::FileGet`]. The agent keeps one output per
    /// action, at most 30 minutes. Agents before 1.11.0 fail to parse it and close the connection.
    ActionOutput(crate::ActionName, u64),
    /// Send the Wake-on-LAN magic packet for `mac` by UDP broadcast, to `broadcast` and to
    /// 255.255.255.255, ports 7 and 9. `broadcast` must be the directed broadcast address of one
    /// of the agent's own IPv4 subnets; the agent checks this itself and sends nothing else. The
    /// output is `woke <mac> <broadcast>`. Agents before 1.9.0 fail to parse it and close the
    /// connection.
    Wake {
        mac: crate::Mac,
        broadcast: Ipv4Addr,
    },
}

impl Op {
    pub fn is_power(self) -> bool {
        matches!(self, Op::Restart | Op::Shutdown)
    }

    /// A screenshot of any screen: the bytes come on a stream, as [`Op::Screenshot`].
    pub fn is_screenshot(self) -> bool {
        matches!(self, Op::Screenshot | Op::ScreenshotOf(_))
    }

    /// The whole output of a ready action's run: the text comes on a stream, as a file.
    pub fn is_action_output(self) -> bool {
        matches!(self, Op::ActionOutput(..))
    }

    /// The folder and name of the file that a `file_get` or `file_get_in` gets.
    pub fn file_to_get(self) -> Option<(crate::Folder, crate::FileName)> {
        match self {
            Op::FileGet(name) => Some((crate::Folder::Downloads, name)),
            Op::FileGetIn(f) => Some((f.folder, f.name)),
            _ => None,
        }
    }
}

/// A command from the controller to one device (ADR 0006).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub command_id: CommandId,
    pub owner_id: OwnerId,
    pub target: DeviceId,
    pub op: Op,
    pub issued_at: u64,
    pub expires_at: u64,
    /// Nonce from the agent `Hello` of this connection, base64url.
    pub session_nonce: String,
    /// Values for the parameters of a ready action: only with [`Op::RunAction`], and only to
    /// agents from 1.11.0 (an older agent ignores the field and would run the entry as written).
    /// Signed with the rest; [`crate::check_command`] refuses values on any other operation and
    /// past the limits of [`crate::values_within_limits`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<crate::ActionValue>,
}

// `Op` is copied everywhere in the bot and the agent: it must stay `Copy`, so it holds no
// `Vec` or `String` (values travel in [`Command::values`]).
const _: fn() = || {
    fn copy<T: Copy>() {}
    copy::<Op>();
};

/// Why an agent refused a command without running it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reject {
    Expired,
    ClockSkew,
    BadNonce,
    WrongTarget,
    Malformed,
}

/// Agent journal states of one command (ADR 0006, "One state table").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OpState {
    Accepted,
    Executing,
    Completed {
        output: Option<String>,
    },
    Failed {
        reason: String,
    },
    Interrupted,
    Uncertain,
    Rejected {
        reason: Reject,
    },
    /// Final state of `rotate_key`. The old key signs the result that carries it (ADR 0019).
    KeyRotated {
        rotation: KeyRotation,
    },
}

impl OpState {
    pub fn is_final(&self) -> bool {
        !matches!(self, OpState::Accepted | OpState::Executing)
    }
}

/// Result of one command, signed by the target device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpResult {
    pub command_id: CommandId,
    pub device_id: DeviceId,
    pub op: Op,
    pub seq: u64,
    #[serde(flatten)]
    pub state: OpState,
    pub at: u64,
    /// A ready action's run: its start time in unix ms, which [`Op::ActionOutput`] names. None
    /// from agents before 1.11.0 and for other operations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<u64>,
    /// A ready action's run: the output in the result is only its end, and the agent keeps the
    /// whole text for [`Op::ActionOutput`]. None from agents before 1.11.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_cut: Option<bool>,
}

impl FromDevice for OpResult {
    fn device_id(&self) -> DeviceId {
        self.device_id
    }
}

/// First message of an agent on each connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub device_id: DeviceId,
    pub seq: u64,
    pub boot_id: String,
    pub agent_version: String,
    /// 16 random bytes, base64url. New for each connection.
    pub session_nonce: String,
    /// Final results that the controller did not acknowledge yet.
    pub unacked: Vec<OpResult>,
    /// The device's screens (docs/ARCHITECTURE.md, "Display information"). None from an agent
    /// older than this field; an older bot ignores it, because JSON bodies allow unknown fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<crate::DisplayInfo>,
    /// The relay the agent uses now (ADR 0032). None: no relay, or an agent older than this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<crate::RelayText>,
    /// The device's wired and wireless network cards, for Wake-on-LAN through a neighbour
    /// ([`Op::Wake`]). Empty from an agent before 1.9.0; an older bot ignores the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nics: Vec<crate::Nic>,
}

impl FromDevice for Hello {
    fn device_id(&self) -> DeviceId {
        self.device_id
    }
}

/// Controller acknowledgement of results it stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {
    pub target: DeviceId,
    pub command_ids: Vec<CommandId>,
}
