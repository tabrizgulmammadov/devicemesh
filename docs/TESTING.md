# Testing strategy

Status: Phase 0 plan. No test exists yet.

## Levels

| Level | What | Where it runs |
|-------|------|---------------|
| Unit | Envelope sign and verify, `seq` rules, state merge, journal recovery, name resolution | `cargo test`, CI on Windows, Linux, macOS |
| Component | Agent with a fake clock, fake OS power API, fake SMTP. Bot with a fake Telegram API and a fake IMAP store | `cargo test`, CI on all three |
| Integration | Real bot and real agents on the same machine or LAN, real iroh, development mailbox, test bot | Manual, then a scripted run per release |
| Network lab | NAT, CGNAT, UDP blocked, IPv6, VPN | `sudo scripts/lab/nat-lab.sh` on Linux: real NAT rules in network namespaces (`apps/telegram-bot/tests/nat_lab.rs`). Port mapping and VPN: manual with VMs and router settings |
| Platform | Service install, boot, restart, shutdown, secret protection | Real or virtual machines of each OS |

Rules:

- Each test calls the code the way a user of the code does and checks a literal expected result.
- Each failure case below needs a test, not only the success case.
- A platform counts as supported only when its tests ran on it.

## Required cases

### Device ownership and isolation

- [x] One owner pairs three devices. Each has a different `DeviceId` and a different key. A second pairing with a known key is refused. (`apps/telegram-bot/tests/registry.rs`, Windows)
- [x] All three send to the same mailbox. Each event goes to the correct device record. (`apps/telegram-bot/tests/registry.rs`, Windows) Gmail label per device: see Email.
- [x] Revoke one device. The others still work. Events of the revoked device are not applied (security note). (`apps/telegram-bot/tests/registry.rs`, Windows)
- [x] Two devices with the same alias. The bot asks which one. The command contains the selected `DeviceId`. Also for `/restart`: the confirm names the selected device. (`apps/telegram-bot/tests/pairing.rs`, Windows)

### Email

- [ ] Gmail: label `DeviceMesh/Devices/<DeviceId>` is created and added.
- [x] Generic IMAP with folder creation: folder is created and mail is copied. `CREATE "DeviceMesh.Devices.<DeviceId>"` with the server's delimiter, then `UID COPY`; a folder that already exists still gets the copy; a changed `UIDVALIDITY` copies nothing; Gmail gets the label and no copy. (`apps/telegram-bot/tests/mail.rs` with a fake IMAP server, Linux. A real server: not checked.)
- [x] Provider without folder creation: routing still works. A refused `CREATE` for a folder that is not in the `LIST`, or a flat namespace, gives no view and no error, so nothing waits for a retry; the events are applied before the view step. (`apps/telegram-bot/tests/mail.rs` with a fake IMAP server, Linux)
- [x] IMAP IDLE: a new message (`EXISTS`) wakes the read, a flag change does not, the IDLE is renewed after its timeout, a lost connection ends the watch with an error, and a server without `IDLE` ends it with no error. (`apps/telegram-bot/tests/mail.rs`, fake IMAP server, Linux, 2026-12-13.) A real server: not checked.
- [x] Same email twice: one state change. (`apps/telegram-bot/tests/mail.rs`, Windows), (`apps/telegram-bot/tests/registry.rs`, Windows)
- [x] Old `IP_CHANGED` arrives after a newer one: current IP does not change. (`apps/telegram-bot/tests/registry.rs`, Windows)
- [x] Delayed and out-of-order events: history complete, state correct. Events that arrive in reverse order are all applied, so each mail gets the device label; each field keeps the value of its highest `seq`. (`apps/telegram-bot/tests/registry.rs`, Windows)
- [x] Forged email with valid headers and no valid signature: quarantined, the record does not change. Also an unknown signer and another owner. (`apps/telegram-bot/tests/mail.rs`, Windows), (`apps/telegram-bot/tests/registry.rs`, Windows)
- [x] Paired device A signs an event that names device B: not applied, security note. (`apps/telegram-bot/tests/registry.rs`, Windows)
- [x] `PAIR_REQUEST` with a wrong MAC, an expired or a used `pairing_id`: rejected. Only a request with a correct MAC (late, or a known device) is shown to the owner, once per code; the others are only logged. (`apps/telegram-bot/tests/pairing.rs`, `crates/protocol/tests/protocol.rs`, Windows)
- [x] Events from a `pending` device: not applied until approval, then applied in `seq` order. (`apps/telegram-bot/tests/registry.rs`, Windows)
- [x] Send budget used up with several `OPERATION_RESULT` events waiting: no result is dropped. (`mail::tests`, Windows, stub transport, 2026-12-09)
- [x] Header `Device-ID` differs from the payload: the signed event stands (only the device's key signed it), and the owner gets a security note. (`apps/telegram-bot/tests/mail.rs`, Windows)
- [x] SMTP down for 2 hours: events stay in the outbox and are sent later, in order. Three events, failed tries at the backoff times for 2 hours (the next try is at most 1 h + 20 % later), then all three sent in queue order; failures do not use the send budget. (`apps/agent/src/mail.rs` `smtp_down_for_two_hours_*` with a failing stub transport and set times, Windows. A real SMTP outage: not checked.)
- [x] Send budget used up: newest event per type is kept and sent later. (`mail::tests`, Windows, stub transport, 2026-12-09)
- [x] `UIDVALIDITY` changes: full re-read without duplicate state changes. (`apps/telegram-bot/tests/mail.rs`, Windows)

### Network

- [ ] Direct IPv4 on LAN.
- [ ] Direct IPv6 with an open firewall port. Lab test ready: `nat_lab.rs` `public_ipv6_with_an_open_port_is_a_direct_path` (topology `ipv6-open`: IPv4 behind NAT, IPv6 routed, UDP open to the agent port only). Not run yet: the cloud kernel has IPv6 turned off.
- [ ] Port-mapped IPv4 with UPnP or NAT-PMP.
- [x] CGNAT, no relay: bot shows `unreachable` with a reason. 2026-12-14, Linux (cloud), `scripts/lab/nat-lab.sh`: the device behind a home router and a carrier NAT in `100.64.0.0/10`; `no answer in 30 s` after 30.0 s. With the relay on: it answers, and the path moved to direct through both NATs at once (`cgnat_without_relay_*`, `cgnat_with_relay_*`). A real carrier: not checked.
- [x] Symmetric NAT, no relay: same. 2026-12-14, Linux (cloud), `scripts/lab/nat-lab.sh`: the router maps each destination to a new random port (`MASQUERADE --random-fully`) and drops new inbound traffic; `no answer in 30 s`.
- [x] Symmetric NAT with an opt-in relay: bot shows the path type. 2026-12-14, Linux (cloud), `scripts/lab/nat-lab.sh`:
  - Bot on a public address: the reply names `Direct(203.0.113.2:<mapped port>)` after about 90 ms. The relay introduced the two sides, and the bot answered on the port the device's NAT opened.
  - Bot behind its own home router too (topology `both-nat`): the reply names `Relay`, also on a second command 5 s later. The lab relay is plain HTTP without QUIC address discovery, so neither side learns its public address. A relay with QUIC address discovery (TLS) could move this to direct: not checked.
  - A real router: not checked.
- [x] `/connect`: a read-only `uptime` whose reply shows the path and the round-trip time; a direct dial names the address that carried it; `result uncertain` and `unreachable` keep their meaning. 2026-12-13, Linux (cloud): `tests/pairing.rs` `connect_dials_a_read_only_command_and_the_reply_shows_the_path_and_the_round_trip`, `tests/connection.rs` `the_answer_names_the_direct_address_that_carried_the_command`. A real LAN or NAT: not checked.
- [x] Opt-in relay on one host: a device with no known address answers over a local relay (plain HTTP), the reply names the path, and with no relay the same dial is `unreachable`. 2026-12-13, Linux (cloud): `apps/telegram-bot/tests/relay.rs`, `tests/pairing.rs` `with_a_relay_set_each_reply_names_the_path_and_the_dial_carries_the_relay`. A TLS relay and a real NAT: not checked.
- [ ] Existing VPN (Tailscale or WireGuard): connects over the VPN address.
- [x] UDP blocked, relay on: 2026-12-14, Linux (cloud), `scripts/lab/nat-lab.sh`: the router forwards no UDP; the command goes over the relay and the reply names `Relay` (`udp_blocked_goes_over_the_relay`).
- [x] UDP blocked: `unreachable`, no crash, no busy loop. 2026-12-13, Linux (cloud): `tests/connection.rs` `udp_blocked_gives_unreachable_without_a_busy_loop_and_the_bot_still_dials` dials a UDP socket that drops every datagram, which is what a firewall that blocks UDP without ICMP gives. Result: `unreachable: no answer in 30 s` after 30.0 s, 16 datagrams sent in that time, and the same bot endpoint then reaches a real agent. A real firewall: not checked.
- [x] Connection flood: more than 8 connections at one time are refused, and one source (IP address, or peer key through a relay) holds at most 4; a closed one frees its slot. (`tests/connection.rs`, `apps/agent/src/slots.rs` unit test, Windows)
- [x] STUN: foreign packets do not extend the timeout. (`apps/agent/src/stun.rs`, Windows)
- [x] Multiple interfaces: all addresses reported. The agent set (`net::addresses`) was compared with the OS list: Windows, three IPv4 interfaces (Ethernet and two Hyper-V switches), all three present; Linux in WSL, `eth0` and a second (dummy) interface, both present. Link-local IPv6 (`fe80::/10`) is not in the set: iroh leaves it out. (Manual run, 2026-12-11. macOS: not checked.)
- [x] Local address changes: one `IP_CHANGED` after 60 seconds stable, none for the same set. (`net::tests::settle_*` with paused time, `tests/addr_change.rs`, Windows; real run with `ip addr add` and `del` in WSL Ubuntu 26.04, 2026-12-09)
- [x] Public IP changes: one `IP_CHANGED` per new STUN answer; the same answer, a bad answer or a restart sends none. Behind NAT no local event shows the change, so the agent asks again every 30 minutes (`node::PUBLIC_IPV4_EVERY`) and after each settled local change; the 30-minute period also limits a flapping public IPv4. (`tests/addr_change.rs` `public_ipv4_from_stun_goes_out_when_it_changes` with a loopback STUN server, Windows. Real NAT: not checked.)
- [x] Connection after the device address changed: 2026-12-13, Linux (cloud). (1) `tests/connection.rs` `after_the_device_moves_the_same_bot_endpoint_reaches_the_new_address`: the agent stops and comes back on another port; the same bot endpoint gets `unreachable` on the old address and reaches the new one at once. (2) `address_change_on_the_host_the_agent_and_the_bot_follow_it` (ignored: needs root and `ip`, run by hand in the cloud VM): a second address on the default-route interface is removed and another added while the agent runs. The agent endpoint shows the change in under 10 s without a restart. A bot that talked to the device before still reaches it through the stale address, because iroh learned the device's other addresses during the earlier connection. A new bot endpoint reaches the new address within 5 s and gets `unreachable` on the removed one. iroh leaves addresses on the loopback interface out, so the test cannot use `lo`. Sleep and resume, Wi-Fi to cable, a real router: not checked.
- [ ] Sleep and resume: discovery runs again, no `BOOT` event. Open point (2026-12-11): on Windows the boot marker is `now - GetTickCount64()` (sysinfo 0.40.5 `src/windows/system.rs`). If the tick count stops during sleep, a sleep longer than 60 s looks like a new boot. Microsoft does not state it; the [GetTickCount64 page](https://learn.microsoft.com/en-us/windows/win32/api/sysinfoapi/nf-sysinfoapi-gettickcount64) sends readers to `QueryUnbiasedInterruptTime` for time in the working state only, which suggests the tick count includes sleep. Not verified: the test machine had not slept. Check: sleep the PC for 5 minutes, then compare `GetTickCount64` with `QueryUnbiasedInterruptTime` and the agent log. macOS uses `kern.boottime`, Linux `/proc/sys/kernel/random/boot_id`: both stay the same across sleep (not checked on a device).

### Commands

- [x] Duplicate command (same `command_id`): stored result, no second run. (`tests/connection.rs`, Windows)
- [x] Expired command: rejected, state `expired`. (`tests/connection.rs`, Windows)
- [x] Command with the nonce of an old session: rejected, `bad_nonce`. (Unit level: `crates/protocol/tests/protocol.rs` `command_checks`, Windows)
- [x] Command signed by a key that is not the controller key: rejected. The connection from another key ends before `Hello`. (`tests/connection.rs`, Windows)
- [x] Wrong target `DeviceId` or owner: rejected, `wrong_target`. (Unit level: `crates/protocol/tests/protocol.rs` `command_checks`, Windows)
- [x] Revoked device: bot does not dial it. (`tests/pairing.rs`, Windows)
- [x] Agent unavailable: `unreachable` in Telegram. (Unit level: `tests/pairing.rs`, wrong device key: `tests/connection.rs`, Windows)
- [x] Pairing code message: closed after the device pairs or the code expires, deleted once; `sendMessage` returns the message ID that `deleteMessage` uses. (`tests/pairing.rs`, `tests/bot.rs` with a fake Telegram server, Windows)
- [x] Mini App (ADR 0018): approve, revoke, restart and shutdown from the page act at once (the page asks first); a repeat finds no pending or no active device; an unknown device gets no dial; `v: 1` is refused; the snapshot has the fingerprint of pending devices only; a pending device gets no operation; the pairing code and command output never enter the snapshot; strict `sendData` parser with `dev`. (`tests/pairing.rs`, Windows)
- [x] Mini App snapshot has `w`, the last time the bot heard from each device. (`tests/pairing.rs`, Linux)
- [ ] Mini App inside Telegram: `sendData`, reply keyboard text buttons, `copy_text`. (Not checked)
- [ ] Redesigned page inside Telegram (2026-12-13): light and dark theme, bottom buttons on 7.10+, page buttons before, the details sheet and the back button, the launch check from the menu button and the profile. (Not checked; no browser in the cloud session either)
- [x] Agent killed during `status`: bot shows `Result uncertain`. A fake agent reads the command and closes the connection: the dial gives "no result", not "unreachable"; the reply says the result is uncertain. (`apps/telegram-bot/tests/connection.rs`, `apps/telegram-bot/tests/pairing.rs`, Windows)
- [x] Restart and shutdown ask first. Only the chat confirm for the same device and operation, inside 2 minutes, dials. Another device, another operation, an expired question and a second tap only ask again. (`tests/pairing.rs`, Windows)
- [ ] Restart: `Executing`, then `Completed` after the `BOOT` event. (Recovery table: unit tests in `apps/agent/src/power.rs`, Windows. A real reboot: not done.)
- [ ] Shutdown: `Executing, device offline as expected`, then `Completed` after the next boot inside the 10-minute window. (Recovery table: unit tests, Windows. A real shutdown: not done.)
- [x] Restart request fails at the OS: `Failed`, with the exit status and the error text. (`tests/connection.rs`, simulated OS refusal, Windows)
- [x] Agent restarts but the machine does not: `INTERRUPTED`, not `Completed`. The next start queues `OPERATION_RESULT`. (`tests/connection.rs`, Windows)
- [x] OS accepts the request but the machine stays up: `FAILED not_executed` after the deadline. The final result does not change after that. (`tests/connection.rs`, simulated with a 300 ms window, Windows. `shutdown /a` on a real machine: not done.)
- [x] Late final result: the bot accepts it once, only from the same device, after a bot restart too. (`tests/pairing.rs`, Windows)
- [x] Bot crashes after it receives `/restart` and before it confirms the Telegram offset: after start, no second command is created. (`tests/pairing.rs`, Windows)
- [x] Bot crashes during a dial: after start, the owner gets one note per cut command (read-only: no answer, send again; restart or shutdown: result when the device sends it). The next start does not repeat it. (`tests/pairing.rs`, Windows)
- [x] Result produced while the bot is offline: delivered in `Hello` on the next connection, shown once and acknowledged with a signed `Ack` on the next dial. (`tests/connection.rs`, `tests/pairing.rs`, Windows)
- [x] Live status with a lower `seq` than an already applied email event: does not overwrite newer fields. The bot applies the verified `Hello` of each dial: its `agent_version` with its `seq` (the agent counter that email events also use). An older `Hello` keeps the email value, a newer one wins, and a later delayed email does not undo it; a pending or revoked device gets no change. The `status` result is text and sets no registry field. (`apps/telegram-bot/tests/registry.rs`, `apps/telegram-bot/tests/pairing.rs`, `apps/telegram-bot/tests/connection.rs`, Linux)

- [x] Device key rotation (ADR 0019): the agent answers `/rotatekey` with a proof signed by the new key, mails `KEY_ROTATED` signed by the old key, stores the new key, binds again on the same port with the new key, and the old key gets no answer. (`apps/telegram-bot/tests/connection.rs`, Linux)
- [x] A crash after the new key is stored and before the event and the result: the next start finishes the rotation once. (`apps/agent/src/node.rs` unit test, Linux)
- [x] The bot takes the new key only from a `RotateKey` it journaled and with a proof that verifies; the old key verifies only events up to the rotation `seq`; a lost result is applied from the email, also after a bot restart; a repeat changes nothing; the Mini App "New key" dials at once. (`apps/telegram-bot/tests/rotation.rs`, Linux)
- [x] Controller key change: the agent takes the new key only from the old controller key with a proof by the new key, stores it in `config.toml`, and accepts only the new key after it, also in a new process. (`apps/telegram-bot/tests/connection.rs`, `crates/protocol/tests/protocol.rs`, Linux)
- [x] Controller key change in the bot: new codes carry the new key; a device moves at its next dial; a failed move is told once; the change ends itself when the last device moved; a revoked device does not count; `--finish` lists the devices left on the old key; a key cut before the journal is used again; the journal rebuilds each device's key. (`apps/telegram-bot/tests/controller_key.rs`, Linux)
- [ ] Device key rotation on a real device on Windows and macOS. (Not checked)
- [ ] Controller key change with a running service bot and real devices. (Not checked)

### Email privacy (ADR 0023)

- [x] The agent's mail body is sealed to the pinned controller key: the addresses are not in the mail, the bot opens it with that key and the signature still verifies. Another controller key cannot open it. During a key change the bot opens mail to the old or the new key. A changed body, a low-order ephemeral key and a body to another key are rejected. A plain body from an older agent is still read. (`crates/protocol/tests/protocol.rs`, `src/sealed.rs`, `apps/agent/tests/pair.rs`, `apps/telegram-bot/tests/mail.rs`, Linux, 2026-12-13)
- [x] Remote desktop protocol (ADR 0026): the grant has a fixed JSON shape and verifies in a signed command; a grant counts only for its viewer key and session, inside its 10-minute life; only `control` allows input; every desktop message round-trips; truncated bodies, trailing bytes, unknown tags, tiles over 64×64 or over the size limit are refused; an agent without the session answers a grant with a reason. (`crates/protocol/tests/desktop.rs`, `apps/telegram-bot/tests/connection.rs`, Linux, 2026-12-14)
- [x] Remote desktop sessions and monitors (ADR 0027): `Targets` and `Select` round-trip; a select is not input; more than 32 sessions, 16 monitors or a 256-byte name, bad UTF-8, a bad session kind, a cut body or trailing bytes are refused; the helper pipe messages (`Hello`, `Monitors`, `Stream`, `Open`, `Start`, `Monitor`) round-trip and their tags do not mix with the desktop tags (`crates/protocol/tests/desktop_targets.rs`). Linux, 2026-12-14.
- [x] Remote desktop session in the agent (ADR 0026): with `remote_desktop` off a grant fails and a viewer is closed; a viewer needs a grant for its own key and session, uses it once, and another key does not use it up; an expired grant is denied; one session at a time; `view` drops input, `control` passes it; `desktop_stop`, Stop at the device, a missing helper, bad bodies and 30 minutes without input end the session with a reason. (`apps/agent/src/desktop.rs` with a fake helper, `apps/telegram-bot/tests/desktop.rs` over iroh on localhost, Linux, 2026-12-14)
- [x] Remote desktop session and monitor switch (ADR 0027): the viewer gets `Targets` before anything else; the stream starts on the console session and its primary monitor; a select of another monitor sends `ToHelper::Monitor` to the same helper; a select of another session starts that session's helper with the chosen monitor and then closes the old stream; a select works in `view` mode while input is still dropped; an unknown session or monitor, or a helper that does not answer, gets `Targets` again and the old stream stays; changed targets are sent again; `Targets` from a helper are not passed on; no targets or a dead console helper end with `HelperGone`. Over iroh, the viewer shows the targets and a select switches to the second session's pixels. (`apps/agent/src/desktop.rs`: `targets_come_first_and_the_stream_starts_on_the_console_primary_monitor`, `the_default_is_the_console_and_its_primary_monitor`, `a_select_of_another_monitor_goes_to_the_same_helper`, `a_select_of_another_session_starts_its_helper_then_closes_the_old_stream`, `select_works_in_view_mode_and_input_is_still_dropped`, `an_unknown_target_or_a_failed_open_resends_targets_and_keeps_the_stream`, `changed_targets_reach_the_viewer_again`, `targets_from_a_helper_are_not_passed_on`; `apps/viewer/tests/session.rs`: `the_viewer_sees_the_targets_and_a_select_switches_to_another_session`; `apps/viewer/src/session.rs`: `the_picker_labels_and_the_default_target`, `a_pick_stays_after_its_screen_and_goes_back_when_the_agent_answers_targets`. Linux, 2026-12-14.) The pickers in the window: not checked on a display.
- [x] Remote desktop viewer (ADR 0026): over iroh on localhost with a real agent and a fake helper, the viewer draws a zstd tile and an edge tile of known pixels as RGBA at their places; in `control` a mouse move, a click and a key reach the helper; in `view` the viewer sends no input; Stop at the device and a used link come back as plain sentences; bad links, a wrong device key and another viewer key are refused. The key table and the tile copy (tiles smaller than 64, tiles past the edge, bad tiles) have unit tests. (`apps/viewer/tests/session.rs`: `a_control_session_draws_the_tiles_and_a_click_reaches_the_helper`, `a_view_session_drops_input_before_the_network`, `the_end_reason_reaches_the_viewer_and_a_link_works_once`, `bad_links_are_refused`; `apps/viewer/src/keymap.rs`, `session.rs`, `config.rs` unit tests, Linux, 2026-12-14.) The window was checked by hand on Linux X11 (Xvfb). A real Windows or macOS display: not checked.
- [ ] A sealed event through real Gmail reaches the bot and updates the registry.

### Telegram

- [x] Update from a user who is not the owner: ignored, counter increases. (`apps/telegram-bot/tests/bot.rs`, Windows)
- [x] Owner in a group chat: ignored. (`apps/telegram-bot/tests/bot.rs`, Windows)
- [ ] Telegram unreachable for 10 minutes: bot recovers, no lost results. Unit level done: the bot outbox keeps replies and notes in order through no answer and 429, drops a message that Telegram refuses (4xx), and holds at most 100. (`tests/bot.rs` with a fake Telegram server, Windows). A real outage: not checked.
- [x] Result after a delay: the operation message is edited. The restart or shutdown reply that waits for the final result is the operation message; the bot journals its message ID (`OpMessage`). The final result from `Hello` or an email edits it, also after a bot restart, and still goes out as a new note, because Telegram sends no notification for an edit. A second copy of the result edits nothing; a result that is final at once needs no edit. (`apps/telegram-bot/tests/pairing.rs`, `apps/telegram-bot/tests/bot.rs` with a fake Telegram server, Linux. A real Telegram chat: not checked.)
- [x] Alias with Telegram markup characters: shown as text. The bot sets no `parse_mode`, and an alias keeps only letters, digits, space and `-_.()`. (`apps/telegram-bot/tests/pairing.rs`, Windows)
- [x] Live Mini App `initData` (ADR 0021): a correct signature gives the user ID; another bot token, a changed user ID, an `auth_date` over 1 hour old or 2 minutes ahead, no `hash`, a field twice, no `user` and over 4096 bytes are refused. (`apps/telegram-bot/tests/live.rs`, Linux)
- [x] Live Mini App actions: the owner gets a fresh list (page only, no chat message) and a pairing code (chat too); another Telegram user gets 403, a bad signature 401. (`apps/telegram-bot/tests/live.rs`, Linux)
- [x] Live Mini App endpoint: `POST /v1` with the page origin passes; another origin 403, another path or GET 404, an unknown field 400, a body over 8 KiB 413, `initData` without a valid signature 401 and not counted in the rate limit (audit L5); it binds only a loopback address; `load` refuses `api_listen` without `api_url`, a public `api_listen`, an `api_url` that is not `*.ts.net`, live mode without `miniapp_url`. (`apps/telegram-bot/tests/live.rs`, `src/live.rs` unit tests for the rate limit, Linux)
- [x] Button menu (ADR 0025): `/menu` and `/start` list each device with Pair and Refresh; read buttons dial an approved device only; restart, shutdown, a new key, approve and revoke act only after a Yes for the same device and step within 2 minutes; a press from anyone but the owner in the private chat is ignored; strict callback data of at most 64 bytes; a press is never handled twice; `answerCallbackQuery` and `editMessageText` with inline buttons. (`apps/telegram-bot/tests/menu.rs`, `tests/bot.rs` with a fake Telegram server, Linux)
- [x] Remote desktop commands (ADR 0026, step 6): `/viewer add CODE` shows the fingerprint and stores the key only after a Yes for that key within 2 minutes, also after a bot restart and from the journal alone; a bad code is refused; `/viewer revoke` removes one and says so; `/desktop` without a viewer explains and sends nothing; it never takes a raw key or an unknown fingerprint; with several viewers it asks which; `control` asks first and only a fresh Yes sends the grant; the menu button grants view; a view grant reaches a real agent, the reply's link parses and opens that session; `stop` ends it; an agent with remote desktop off gives its reason; the link line gets a code block. (`apps/telegram-bot/tests/viewer.rs`, `tests/menu.rs`, Linux, 2026-12-14)
- [ ] Button menu inside Telegram: buttons, the edit in place, the short note on top. (Not checked)
- [ ] Live Mini App with a real Tailscale Funnel host, opened from the menu button inside Telegram: list loads, an operation shows its outcome, the `initData` check matches Telegram's. (Not checked)

### Reliability

- [x] Agent crash: `RECOVERED` event, journal intact. A start on the same boot without a clean stop queues `RECOVERED` (reason `agent_crash`, outage 0: the crash time is not known) with the power results decided at this start; a clean stop (`stopped`, called after SIGTERM, Ctrl+C or the Windows service stop) queues nothing. (`apps/agent/tests/addr_change.rs`, `apps/telegram-bot/tests/connection.rs`, Windows; agent tests also on Linux in WSL. A real systemd or launchd stop: not checked.)
- [x] Torn last journal line: cut off, earlier records kept. A damaged line in the middle is an error. (`crates/store/tests/store.rs`, Windows)
- [x] Journal rotation at 1 MiB: a new file starts with the snapshot, two old files stay, a third goes. A crash during the rotation leaves one complete journal. (`crates/store/tests/store.rs`, Windows)
- [x] Service log at the cap: moved to `service.log.1` before it passes the cap, one old file only, a longer line alone in a new file, a restart appends. (`crates/store/tests/log.rs`, Linux, 2026-12-13.) A real Windows service: not checked; the Windows code passes `cargo clippy --target x86_64-pc-windows-gnu`.
- [x] Agent `ops.jsonl` past 1 MiB: rotated at the next command; a new agent process still returns the stored result of a recent command ID and still sends an unacked power result; results older than 7 days leave the current file. (`apps/telegram-bot/tests/connection.rs`, Windows). 
- [x] Bot `journal.jsonl` past 1 MiB: rotated at the next open or update; a new bot process with no `state.json` still has the owner binding, each device decision, the update offset, the open dial and the open power command. (`apps/telegram-bot/tests/pairing.rs`, Windows)
- [x] Agent `state.json` corrupt: `state.json.bak` and the journal are used. Both state files corrupt: empty state, same `DeviceId`, a `SECURITY` event (kind `state_reset`, once). The bot shows it as a security note and names only a kind it knows. (`apps/agent/tests/addr_change.rs`, `apps/telegram-bot/tests/registry.rs`, Windows)
- [x] Bot `state.json` and `.bak` corrupt: state rebuilt from the journal. A revoked device stays revoked. (`apps/telegram-bot/tests/pairing.rs`, `tests/mail.rs`, Windows)
- [x] Bot journal also corrupt: the bot stops with a clear error and does not start with an empty registry. (`apps/telegram-bot/tests/bot.rs` `damaged_journal_stops_the_bot`, Windows)
- [x] Secret file deleted: agent stops with a clear message and does not create a new identity silently. A damaged secret: the same, and `pair` refuses. (`apps/agent/tests/pair.rs`, Windows)
- [x] Bot backup and restore (ADR 0022): a restored folder has the same controller key, bot token and mail address, private files, and opens; a wrong passphrase writes nothing; a folder with an installation is refused; a changed header or body fails; a file that asks for a huge Argon2 cost is refused. (`apps/telegram-bot/tests/backup.rs`, `src/backup.rs`, Linux, 2026-12-13)
- [ ] Bot moved to a second real host with `backup` and `restore`: the devices answer commands from the new host with no new pairing.
- [x] Clock 5 minutes off: commands fail with `clock_skew`. Events still ordered by `seq`. An agent clock 5 minutes behind gives `clock_skew`; 5 minutes ahead gives `expired` (the command is too old for the agent). The owner reads both as a clock difference over 30 seconds. `seq` is `max(last + 1, now)`, so it still grows. (`apps/telegram-bot/tests/connection.rs`, `apps/telegram-bot/tests/pairing.rs`, `crates/protocol/tests/protocol.rs`, Windows)
- [x] Network down for 1 hour: one `RECOVERED` event after it returns. An outage is the time with no public IPv4 from any STUN server; 30 minutes or more gives `RECOVERED` (reason `network_outage`, length from the first failed ask) in place of `IP_CHANGED`; 9 minutes gives nothing; while STUN fails, the agent asks every 60 seconds. (`apps/agent/tests/addr_change.rs` with a loopback STUN server and set times, Windows. A real outage: not checked.)

### Platform

| Case | Windows | Linux | macOS |
|------|---------|-------|-------|
| Service starts at boot before login | [ ] | [ ] | [ ] |
| Service account has only the planned privileges | [ ] | [x] WSL Ubuntu 26.04, 2026-12-08: user `_devicemesh` (re-run after the rename), `CapEff` and `CapBnd` 0, `NoNewPrivs` 1, `/etc` read-only | [ ] |
| Restart works through the privileged path only | [ ] | [ ] | [ ] |
| Shutdown works through the privileged path only | [ ] | [ ] | [ ] |
| Secret file not readable by a normal local user | [ ] | [x] WSL, 2026-12-08: directory 0700, files 0600, `nobody` gets "Permission denied" | [ ] |
| Boot marker changes on reboot, not on agent restart | [ ] | [ ] | [ ] |
| Windows Fast Startup shutdown and power on: treated as resume, no `BOOT` | [ ] | n/a | n/a |
| Virtual account gets `SeShutdownPrivilege` through the installer | [ ] | n/a | n/a |
| Install script: install, run again, uninstall (keeps data) | [ ] | [x] WSL, 2026-12-08 | [ ] |
| polkit rule: `_devicemesh` gets `reboot`, `power-off` and their `-multiple-sessions` variants; `-ignore-inhibit` and `hibernate` denied | n/a | [x] WSL, 2026-12-08, `pkcheck`; logind `CanReboot` = `yes` (`challenge` for `nobody`). No real reboot. | n/a |
| Update helper start (ADR 0024): `_devicemesh` may `systemctl start --no-block devicemesh-update.service`, not `stop`, `restart` or another unit; macOS: `sudo -n /bin/launchctl kickstart system/devicemesh.update` works, other `launchctl` lines are refused | [ ] | [ ] `pkcheck` or a real device | [ ] real device |
| Agent update download (ADR 0024): the release file and its signature come from `devicemesh-releases` through GitHub's redirect, the helper starts, the installer restarts the agent with the new version, and the bot says "NAME now runs X.Y.Z." | [ ] real device | [ ] real device | [ ] real device |
| Update rollback (ADR 0024): with the bot stopped after "installing", the helper puts the old program back after 10 minutes and restarts the agent; the copy, confirmation and swap have Linux tests (`apps/agent/tests/update_helper.rs`, `apps/telegram-bot/tests/connection.rs`) | [ ] real device | [ ] real device | [ ] real device |
| Another service account cannot read or re-ACL the secret file | [ ] | [x] Ubuntu 24.04 cloud VM (kernel 6.18, no systemd: `systemctl` stubbed), 2026-12-13: `install-agent.sh` with a real pairing, then account `devicemesh-bot` made with the `useradd` line of `install-bot.sh`. As that account (`setpriv`, no extra groups): `cat`, `ls`, `cp`, `mv`, `chmod`, `chown` and `setfacl` on `secret` and on `/var/lib/devicemesh` all denied; directory 0700 and files 0600 with no ACL entries afterwards | [ ] |
| Carrier-grade NAT interface in `100.64.0.0/10` is not labeled VPN | [ ] | [x] 2026-12-13, unit test `net::tests::a_carrier_grade_nat_address_on_a_plain_interface_stays_local` (classification only, no real CGNAT interface) | [ ] |
| Bot service install: init from the script, service runs as its account with no privilege, data 0700/0600 or ACL, no secret in the log, run again without the binary, uninstall keeps data (`bot-service.yml`) | [x] `windows-latest`, CI run 48292209960 | [x] WSL Ubuntu 26.04, 2026-12-09, and `ubuntu-24.04`, CI run 48292209960: `CapEff` 0, `NoNewPrivs` 1, `nobody` cannot read `secret`, a hard link to `/etc/hostname` stays root's (T27) | [x] `macos-latest`, CI run 48292209960 |

### Resource use (Phase 1 gate, ADR 0002)

| Measure | Windows | Linux | macOS |
|---------|---------|-------|-------|
| Stripped binary size | 17.7 MB | 16.1 MB | not checked |
| Idle RSS after 10 minutes | 19.8 MiB working set (7.3 MiB private) | 16.5 MiB (4.0 MiB anonymous) | not checked |
| Idle CPU over 10 minutes | 0.000 s (below the timer resolution) | 0.01 s (0.0017 % of one core) | not checked |
| Network traffic per idle hour | not measured | not measured | not checked |

Method (2026-12-09, commit d64c7dc): `cargo build --release -p devicemesh-agent`, then `strip` on a copy. A throwaway identity was paired with a generated code, with SMTP `127.0.0.1:1` (connection refused, so the retry backoff ran) and no controller. Measurement started 60 s after start and covered 600 s. Windows: `Get-Process` (`WorkingSet64`, `PrivateMemorySize64`, `TotalProcessorTime`), 28 cores. Linux: `/proc/PID/status` and `/proc/PID/stat`, WSL2 kernel 6.18 (a VM, not a native install), 28 cores. The agent had 33 threads on Windows and 29 on Linux: the tokio runtime starts one worker per core, so a small device has fewer.
