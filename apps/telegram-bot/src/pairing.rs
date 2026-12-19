//! Pairing codes, pairing requests, approve and revoke (ADR 0004).

use crate::registry::AuthState;
use crate::text::shown;
use crate::{Bot, BotError, Keys, MAC_SCREEN_NOTE, PAIRING_TTL_MS, Record};
use devicemesh_protocol::Error as ProtocolError;
use devicemesh_protocol::{
    DeviceId, Envelope, PairingCode, PairingId, fingerprint, key_from_text, random_bytes,
};

/// The reply when an approve finds no pending device with that Device ID.
pub(crate) const NO_PENDING: &str =
    "No pending device has this Device ID. Send /devices to see them.";

impl Bot {
    /// The reply with the newest pairing code went out as this message.
    pub fn code_sent(&mut self, chat: i64, message_id: i64) {
        if let Some(c) = self.pairing.last() {
            self.code_messages.push((c.pairing_id, chat, message_id));
        }
    }

    /// Messages that show a code that no longer works (used or expired), to delete once.
    pub fn take_closed_codes(&mut self, now_ms: u64) -> Vec<(i64, i64)> {
        let open = |id: &PairingId| {
            self.pairing
                .iter()
                .any(|c| c.pairing_id == *id && c.expires_at >= now_ms)
        };
        let (keep, closed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.code_messages)
            .into_iter()
            .partition(|(id, ..)| open(id));
        self.code_messages = keep;
        closed
            .into_iter()
            .map(|(_, chat, msg)| (chat, msg))
            .collect()
    }

    pub(crate) fn open_pairing(&mut self, now_ms: u64) -> Result<String, BotError> {
        self.pairing.retain(|c| c.expires_at >= now_ms);
        let code = PairingCode {
            pairing_id: PairingId::new(),
            secret: random_bytes()?,
            owner_id: self.owner_id,
            // A new device gets the new key at once while a change is open (ADR 0019).
            controller_key: self.new_controller.unwrap_or(self.controller_key),
            expires_at: now_ms + PAIRING_TTL_MS,
            // With a relay the code is dm2- and the device starts on it (ADR 0032).
            relay_url: self.relay_text(),
        };
        let encoded = code.encode();
        let mail = self.mailbox.as_deref().unwrap_or("ADDRESS");
        let mailbox = self
            .mailbox
            .as_deref()
            .unwrap_or("the mailbox that this bot reads");
        let text = format!(
            "Pairing code for one new device. It works once, for 10 minutes:\n\n{encoded}\n\n\
             Tap Copy code. On the new device, as an administrator:\n\
             1. Windows: tick the box on the last setup page, or run devicemesh-pair.ps1.\n\
             macOS, Linux: sudo devicemesh-pair --alias NAME --mail {mail} --smtp HOST:PORT\n\
             Paste the code when it asks.\n\
             2. Mailbox: {mailbox}, with its app password.\n\
             3. The script shows each step and says when the device mail went out.\n\n\
             I read the mailbox about every 2 minutes. Then I send the device fingerprint: \
             compare it with the one the script showed, then approve."
        );
        self.pairing.push(code);
        self.keys = Keys::Copy(encoded);
        Ok(text)
    }

    /// Pairing path (ADR 0004): a `PAIR_REQUEST` that matches an open code adds
    /// the device as pending and closes the code. `Ok(Ok(text))` is for the owner: the
    /// message that asks to approve, or why a request with a correct MAC was refused, once
    /// per code. `Ok(Err(reason))` is only logged, so mail from someone without a code
    /// cannot reach the owner.
    pub fn accept_pair(
        &mut self,
        env: &Envelope,
        now_ms: u64,
    ) -> Result<Result<String, String>, BotError> {
        let Some((i, checked)) = self.pairing.iter().enumerate().find_map(|(i, c)| {
            match c.verify_request(env, now_ms) {
                Err(ProtocolError::PairingExpired) => Some((i, None)),
                r => Some((i, Some(r.ok()?))),
            }
        }) else {
            return Ok(Err(
                "no pairing code of this bot process matches (wrong MAC, used, or the bot restarted)"
                    .into(),
            ));
        };
        let code_key = self.pairing.remove(i).controller_key;
        self.keys = Keys::App;
        let Some(req) = checked else {
            return Ok(Ok(
                "A pairing request came after its code expired. I read mail every 2 minutes. \
                 Send /pair for a new code, then run the pair command on the device again."
                    .into(),
            ));
        };
        let refused = |why: String| {
            Ok(Ok(format!(
                "Pairing request from {} refused: {why}. Send /devices to see the known devices.",
                shown(&req.alias)
            )))
        };
        let print = match key_from_text(&req.device_public_key) {
            Ok(k) => fingerprint(&k),
            Err(e) => return refused(e.to_string()),
        };
        if let Err(e) = self.state.registry.add_pending(&req) {
            return refused(e);
        }
        self.journal.append(&Record::DevicePending {
            request: Box::new(req.clone()),
            at: now_ms,
        })?;
        if code_key != self.controller_key {
            self.controller_switched_to(req.device_id, &code_key, now_ms)?;
        }
        let id = req.device_id;
        Ok(Ok(format!(
            "Pairing request\nDevice: {} ({})\nDevice ID: {id}\nFingerprint: {print}\n\n\
             Tap Open DeviceMesh. Compare the fingerprint with the one on the device screen, \
             then tap Approve, or Reject if they differ.\n\
             Without the app, send:\n/approve {id}\nor\n/revoke {id}",
            shown(&req.alias),
            shown(&req.os),
        )))
    }

    /// A device by its full Device ID, so a similar alias can never be approved or revoked by mistake.
    pub(crate) fn find(&self, arg: &str, auth: impl Fn(AuthState) -> bool) -> Option<DeviceId> {
        let arg = arg.to_ascii_lowercase();
        self.state
            .registry
            .devices()
            .find(|d| d.device_id.to_string() == arg && auth(d.auth))
            .map(|d| d.device_id)
    }

    /// `/approve ID`: the text must be the full Device ID of a pending device.
    pub(crate) fn approve_command(&mut self, arg: &str, now_ms: u64) -> Result<String, BotError> {
        let id = self.find(arg, |a| a == AuthState::Pending);
        match id.map(|id| self.approve(id, now_ms)).transpose()? {
            Some(Some(reply)) => Ok(reply),
            _ => Ok(NO_PENDING.into()),
        }
    }

    /// Approve a pending device. `None`: the device is not pending (or not known), nothing changed.
    pub(crate) fn approve(
        &mut self,
        id: DeviceId,
        now_ms: u64,
    ) -> Result<Option<String>, BotError> {
        if self.auth(id) != Some(AuthState::Pending) {
            return Ok(None);
        }
        self.journal.append(&Record::DeviceApproved {
            device_id: id,
            at: now_ms,
        })?;
        self.state
            .registry
            .approve(id, now_ms)
            .map_err(BotError::Usage)?;
        self.state.save(&self.paths)?;
        let mac = self
            .state
            .registry
            .get(id)
            .and_then(|d| d.os.as_ref())
            .is_some_and(|f| f.value.to_ascii_lowercase().contains("mac"));
        let note = if mac { MAC_SCREEN_NOTE } else { "" };
        Ok(Some(format!("Approved {}.{note}", self.name(id))))
    }

    /// `/revoke`, two steps: a name gives the full Device ID to send; the full Device ID revokes.
    pub(crate) fn revoke_command(&mut self, arg: &str, now_ms: u64) -> Result<String, BotError> {
        if let Some(id) = self.find(arg, |a| a != AuthState::Revoked)
            && let Some(reply) = self.revoke(id, now_ms)?
        {
            return Ok(reply);
        }
        let found = self.state.registry.resolve(arg);
        if found.is_empty() {
            return Ok("No device matches. Send /devices to see them.".into());
        }
        let mut text = String::from("To revoke, send the full Device ID:");
        for id in found {
            text.push_str(&format!("\n/revoke {id}   {}", self.name(id)));
        }
        Ok(text)
    }

    /// Revoke a device. `None`: the device is revoked already (or not known), nothing changed.
    pub(crate) fn revoke(&mut self, id: DeviceId, now_ms: u64) -> Result<Option<String>, BotError> {
        if self.auth(id).is_none_or(|a| a == AuthState::Revoked) {
            return Ok(None);
        }
        self.journal.append(&Record::DeviceRevoked {
            device_id: id,
            at: now_ms,
        })?;
        self.state.registry.revoke(id).map_err(BotError::Usage)?;
        self.state.save(&self.paths)?;
        Ok(Some(format!(
            "Revoked {}. Its events are now rejected. If the device is lost, \
             also change the mailbox app password.",
            self.name(id)
        )))
    }
}
