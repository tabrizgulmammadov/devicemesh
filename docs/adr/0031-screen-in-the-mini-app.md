# 0031. The device's screen in the Mini App

- Status: Accepted (owner, 2026-12-17)
- Date: 2026-12-17
- Amends: ADR 0026 (Decision 3: the viewer app is no longer the only viewer; Decision 9: the consent default at pairing), ADR 0030 (step 2: the page's remote desktop part in live mode)
- Related: ADR 0021, ADR 0027, ADR 0028, threats T24, T28, T31, T35
- Amended by: ADR 0035 (2026-12-19): in live mode the page that is the viewer is served by the bot itself, from the signed program; the GitHub Pages copy cannot act.

## Context

Owner request, 2026-12-17: "Men birbasa telegramdaki bot-dan remote desktop etmek isteyirdim ... men idare etmek istediyim pc-de agent-i yukluyende bir defe remote desktop-a icaze vermeliydi ... Agent yuklenende avtomatik remote desktop da hazir olmaliydi. ve botdan remote desktop edib cari device-in ekranina baxa bilmeliydim botdan". (Remote desktop straight from the bot: permission once at install, ready after install, the screen in the bot, no viewer app and no link to copy.)

Follow-ups the same day: a smooth picture, not a few frames a second; the Windows sign-in and lock screens must show; on macOS, the app and the bot say that Screen Recording and Accessibility are turned on once in System Settings.

Facts:

- ADR 0026 has the screen pass from the helper through the agent to a viewer over iroh. Only a holder of a viewer key that the bot signed into a grant can connect.
- In live mode (ADR 0021) the page talks to the bot over HTTPS through Tailscale Funnel. A page cannot speak iroh.
- ADR 0027 already shows the sign-in and lock screens on Windows when the agent service runs as LocalSystem and the consent is `allow`: the helper follows the active console session and the Winlogon desktop.
- macOS lets only the person at the Mac allow Screen Recording and Accessibility. No program can turn them on.

## Decision

1. **The bot is a viewer.** When the live endpoint is on (`api_listen`), the bot makes one viewer key at start. It lives only in memory and is never written to disk; a restart makes a new one. It is not in the `/viewer` list. The bot sends a normal `DesktopGrant` for this key (ADR 0026, Decision 4) and opens the session with the same iroh code as DeviceMesh Viewer, now the crate `devicemesh-viewer-session`.
2. **Page actions.** `{"v":2,"op":"screen","dev":ID,"mode":"view"|"control"}` goes through the bot's main loop with every registry check of `/desktop`. Control asks Yes or Cancel in the page first. The answer carries `tk`, a random 64-hex token for this one session, and no chat message. Three more actions carry the token and skip the main loop after the `initData` check (ADR 0021):
   - `screenstream` with `w`, the page width in pixels: an `application/octet-stream` answer that stays open. Messages are a u32 big-endian length and a kind byte: status (connecting, connected, ended, with a text), size (picture size, screen size, control flag) and patch (x, y, w, h, JPEG). A 4-byte keepalive goes every 10 seconds.
   - `screeninput` with `e`, at most 200 events: `["m",x,y]`, `["b",button,down]`, `["w",dx,dy]`, `["k",hid,down]`, in screen pixels and USB HID key codes, the codes the helper takes.
   - `screenstop`: ends the session.
   A wrong token gets 410 and does nothing. The screen actions have their own rate window, 2400 a minute, so input does not use up the 30 a minute of the other actions.
3. **The picture.** The bot keeps the full screen, scales it down to the page width (at most 1920), compares 32-pixel blocks with the last picture and sends only the changed rectangles as JPEG, quality 72, at most 30 times a second. The helper's own limit goes from 15 to 30 frames a second (`MAX_FPS`). The page draws the patches in order on a canvas.
4. **Input from a phone.** A tap is a click, a drag holds the left button, a long press is a right click, two fingers scroll. A button row sends Esc, Tab, Backspace, Enter and the arrows; the keyboard button opens the phone keyboard and types the text with the US layout. With a real keyboard (Telegram Desktop) the page sends each key by its position. Ctrl+Alt+Del is not sent: Windows takes it only from its own keyboard driver.
4a. **Several screens.** The stream also carries the device's monitors (kind 4, JSON: session, monitor, label, which one is shown), again each time they change. With two or more, the page shows a picker in its top bar; a pick posts `["t",session,monitor]` in `screeninput`, which the bot passes on as the agent's `Select` (ADR 0027). A pick works in view mode too, because it is not input to the device. The session stays open; the agent sends the new screen, or the old list when it cannot switch.
5. **Ready after install.** `devicemesh-agent pair` with no `config.toml` yet writes `remote_desktop = true` and `remote_desktop_consent = "allow"`: the owner allows it once by installing and pairing. A file written before pairing keeps its lines, so `devicemesh-remote-desktop off` before pairing keeps it off. Paired devices keep their own settings. The Windows installer has "Allow remote desktop" ticked; unticking it, or `/REMOTEDESKTOP=0`, turns it off. After pairing, the Windows pair script moves the service to LocalSystem when remote desktop is on, so the sign-in and lock screens show (ADR 0027).
6. **macOS.** The pair script prints the Screen Recording and Accessibility step and opens the Screen Recording page of System Settings. The bot's "Approved" answer for a Mac and the page's remote desktop part for a Mac say the same.
7. **What does not change.** DeviceMesh Viewer, `/viewer` and `/desktop` work as before, for a computer that wants the native viewer. Without live mode the page keeps the viewer flow of ADR 0030.

## Consequences

- The owner opens a screen with one tap in the page. No app, no code, no link.
- The picture passes through the bot host: device, iroh, bot, Funnel, phone. The bot sees every frame, as the bot host already holds the controller key (T19). The Funnel hop is TLS.
- More bandwidth than the viewer: JPEG patches instead of zstd tiles. The page width bounds it.
- A session stops when the page closes, the token is lost or the stream breaks; the grant lasts 10 minutes, as before.

## Not checked

- The stream through Tailscale Funnel to a phone. Funnel is a reverse proxy; whether it passes each part at once is not measured. The Linux tests run the endpoint on loopback.
- Frame rate and CPU on real Windows and macOS devices.
- The Windows sign-in and lock screens with the new default, on a real device.

## Rejected

- WebRTC from the device to the phone: a signalling server and a TURN relay, and the agent would need a WebRTC stack.
- A WebSocket: hyper's upgrade adds code, and a long POST answer plus short input posts is enough.
- Asking on the device each time (`ask`) by default: the owner asked for permission once, at install.

## Progress

- 2026-12-19, the owner in the task chat: the choice belongs in setup, not in a later command ("secim kimi olmalidir qosulma zamani (setup)"). Decision 5 stays the default and setup now asks. Windows: the setup's components page has "Allow remote desktop" and, new, "No question at the screen" (both ticked; unticked, `-Consent ask`; silent `/CONSENT=ask|allow`); one hidden section runs `devicemesh-remote-desktop.ps1` once both are known. macOS and Linux: `devicemesh-pair` asks on, on with a question, or off, with the current setting as the default, also when run again on a paired device; `--remote-desktop allow|ask|off` answers without a terminal; with neither, nothing changes (the install tests run it with no terminal). The choice is still made only at the device (ADR 0026, Decision 6).
- 2026-12-19, the owner: control does nothing and the page needs zoom. A page simulation (jsdom, the real `screen.js`) and `the_mini_app_screen_gets_the_picture_from_the_agent_without_a_chat_message`, which now checks that a move, both button edges, a wheel and a key reach the device's helper, show that the page, the bot and the agent pass input on. What drops it is the macOS helper without Accessibility, which an update of the ad-hoc signed program loses. So the helper now opens the system's Accessibility question once per run (`enigo`'s prompt; it also lists the program, so nobody has to find it with +), and tries input again at most once a second, so turning it on works in the running session. The page keeps the mouse's own pointer (it hid it) and zooms in both modes (up to 4 times; buttons, two fingers, Ctrl and the wheel). Not tried on a real Mac yet.
