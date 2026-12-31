//! Linux X11: monitors from RandR, capture with `GetImage`, input with XTEST. All through the X
//! protocol in Rust (`x11rb`), with one connection per object, so the build needs no C library.
//! The spike saw `xcap` fail some captures because it opens a new connection each time (ADR 0026,
//! Spike results); here a broken connection is opened again a few times before a capture fails.
//!
//! What changed (the DAMAGE and XFIXES extensions): the screen watches the root window, and a
//! frame captures only the 64×64 tiles that the damage touches, or nothing when nothing was
//! damaged. A whole frame still comes every [`REFRESH`] frames, in case a driver or compositor
//! draws without reporting damage, and on every frame when the server has no DAMAGE.
//!
//! Wayland sessions are served by `devicemesh-desktop-wayland` through the portal (ADR 0028,
//! the `wayland` module), not here.

use crate::capture::{Capturer, Changes, Frame, Part};
use crate::control::Backend;
use crate::input::{InputSink, TextFail, TextStep};
use crate::keys::{Key, Side};
use devicemesh_protocol::{Button, Monitor, TILE_SIZE};
use std::collections::HashMap;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::errors::{ReplyError, ReplyOrIdError};
use x11rb::protocol::Event;
use x11rb::protocol::damage::{self, ConnectionExt as _};
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, ConnectionExt as _, GetImageReply, ImageFormat, ImageOrder, Window,
};
use x11rb::protocol::xtest::{self, ConnectionExt as _};
use x11rb::rust_connection::RustConnection;

/// Captures tried again on a new connection before one fails.
const RECONNECTS: u32 = 3;
/// With damage, a whole frame at least this often, in frames: 2 s at 15 frames a second.
const REFRESH: u32 = 30;

/// The X11 backend: the display from `DISPLAY`.
pub struct X11;

impl Backend for X11 {
    fn capturer(&self) -> Result<Box<dyn Capturer>, String> {
        Ok(Box::new(X11Screen::connect(None)?))
    }

    fn input(&self) -> Result<Box<dyn InputSink>, String> {
        Ok(Box::new(X11Input::connect(None)?))
    }

    /// H.264 with Cisco's OpenH264, when it is installed (ADR 0036).
    #[cfg(target_os = "linux")]
    fn video(&self) -> Option<Box<dyn crate::video::VideoMaker>> {
        crate::video::native()
    }

    #[cfg(target_os = "linux")]
    fn encodes_video(&self) -> bool {
        crate::video::linux::available()
    }
}

struct Display {
    conn: RustConnection,
    root: Window,
}

fn open(display: Option<&str>) -> Result<Display, String> {
    let (conn, screen) = x11rb::connect(display).map_err(|e| format!("X11: {e}"))?;
    let root = conn.setup().roots.get(screen).ok_or("X11: no screen")?.root;
    Ok(Display { conn, root })
}

fn err(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}

/// The monitors and screen of one display.
pub struct X11Screen {
    display: Option<String>,
    x: Display,
    rects: HashMap<u32, (i16, i16, u16, u16)>,
    /// `None` on a server without DAMAGE or XFIXES: every frame is whole.
    watch: Option<Watch>,
    planner: Planner,
}

impl X11Screen {
    /// `display` like `:1`; `None` for `DISPLAY`.
    pub fn connect(display: Option<&str>) -> Result<Self, String> {
        let x = open(display)?;
        let watch = watch(&x)?;
        Ok(Self {
            display: display.map(str::to_owned),
            x,
            rects: HashMap::new(),
            watch,
            planner: Planner::default(),
        })
    }

    /// Whether the server reports damage, so unchanged frames are not captured.
    pub fn tracks_damage(&self) -> bool {
        self.watch.is_some()
    }

    fn list(&mut self) -> Result<Vec<Monitor>, Fail> {
        let conn = &self.x.conn;
        let mut out = Vec::new();
        // RandR 1.5 monitors; without RandR, the whole screen is monitor 0.
        let randr = conn
            .extension_information(x11rb::protocol::randr::X11_EXTENSION_NAME)?
            .is_some();
        if randr {
            let reply = conn.randr_get_monitors(self.x.root, true)?.reply()?;
            for m in reply.monitors {
                if m.width == 0 || m.height == 0 {
                    continue;
                }
                let name = conn.get_atom_name(m.name)?.reply()?.name;
                // xcap's id on X11: the first RandR output of the monitor.
                let id = m.outputs.first().copied().unwrap_or(m.name);
                out.push(Monitor {
                    id,
                    name: String::from_utf8_lossy(&name).into_owned(),
                    x: i32::from(m.x),
                    y: i32::from(m.y),
                    width: m.width,
                    height: m.height,
                    primary: m.primary,
                });
            }
        }
        if out.is_empty()
            && let Some(screen) = conn.setup().roots.iter().find(|s| s.root == self.x.root)
        {
            out.push(Monitor {
                id: 0,
                name: "screen".into(),
                x: 0,
                y: 0,
                width: screen.width_in_pixels,
                height: screen.height_in_pixels,
                primary: true,
            });
        }
        self.rects = out
            .iter()
            .map(|m| (m.id, (m.x as i16, m.y as i16, m.width, m.height)))
            .collect();
        Ok(out)
    }

    /// Position and size of monitor `id` on the root window.
    fn rect(&mut self, id: u32) -> Result<(i16, i16, u16, u16), Fail> {
        if !self.rects.contains_key(&id) {
            self.list()?;
        }
        self.rects
            .get(&id)
            .copied()
            .ok_or_else(|| Fail::Other(format!("no monitor {id}")))
    }

    fn grab(&mut self, id: u32) -> Result<Frame, Fail> {
        let (x, y, w, h) = self.rect(id)?;
        let conn = &self.x.conn;
        let reply = conn
            .get_image(ImageFormat::Z_PIXMAP, self.x.root, x, y, w, h, !0)?
            .reply()?;
        pixels(conn, reply, w, h)
    }

    fn grab_changes(&mut self, id: u32, whole: bool) -> Result<Changes, Fail> {
        let (x, y, w, h) = self.rect(id)?;
        let monitor = Rect::new(x, y, w, h);
        let damage = self.damage()?;
        match self.planner.plan(id, monitor, whole, damage.as_deref()) {
            Plan::Whole => self.grab(id).map(Changes::Whole),
            Plan::Nothing => Ok(Changes::Parts(Vec::new())),
            Plan::Areas(areas) => {
                let conn = &self.x.conn;
                // All requests first, then the replies: one round trip.
                let mut cookies = Vec::with_capacity(areas.len());
                for a in &areas {
                    let (ax, ay) = ((monitor.x + a.x) as i16, (monitor.y + a.y) as i16);
                    let (aw, ah) = (a.w as u16, a.h as u16);
                    let cookie =
                        conn.get_image(ImageFormat::Z_PIXMAP, self.x.root, ax, ay, aw, ah, !0)?;
                    cookies.push((a, cookie));
                }
                let mut parts = Vec::with_capacity(cookies.len());
                for (a, cookie) in cookies {
                    parts.push(Part {
                        x: a.x as u32,
                        y: a.y as u32,
                        pixels: pixels(conn, cookie.reply()?, a.w as u16, a.h as u16)?,
                    });
                }
                Ok(Changes::Parts(parts))
            }
        }
    }

    /// The rectangles of the root window damaged since the call before; `None` when the server
    /// cannot tell (no DAMAGE, or the watch is new). Without a damage event since the call
    /// before, nothing was damaged and no request is sent.
    fn damage(&mut self) -> Result<Option<Vec<Rect>>, Fail> {
        let conn = &self.x.conn;
        // Events stay queued until read, so read them all, also without a watch.
        let mut seen = false;
        while let Some(event) = conn.poll_for_event()? {
            if let Event::DamageNotify(e) = event
                && self.watch.as_ref().is_some_and(|w| w.damage == e.damage)
            {
                seen = true;
            }
        }
        let Some(watch) = self.watch.as_mut() else {
            return Ok(None);
        };
        // The report level `NonEmpty` sends one event when the damage stops being empty, so the
        // damage is emptied on every event: the next drawing sends the next event. The server
        // empties it before it takes any image of this frame, so a drawing after that is either
        // in the image or sends an event.
        if std::mem::take(&mut watch.fresh) {
            conn.damage_subtract(watch.damage, x11rb::NONE, x11rb::NONE)?;
            return Ok(None);
        }
        if !seen {
            return Ok(Some(Vec::new()));
        }
        conn.damage_subtract(watch.damage, x11rb::NONE, watch.region)?;
        let region = conn.xfixes_fetch_region(watch.region)?.reply()?;
        Ok(Some(
            region
                .rectangles
                .iter()
                .map(|r| Rect::new(r.x, r.y, r.width, r.height))
                .collect(),
        ))
    }

    /// Run `op`, opening the display again a few times when the connection broke.
    fn retry<T>(&mut self, mut op: impl FnMut(&mut Self) -> Result<T, Fail>) -> Result<T, String> {
        let mut tries = 0;
        loop {
            match op(self) {
                Ok(done) => return Ok(done),
                Err(Fail::Broken(e)) if tries < RECONNECTS => {
                    crate::log(&format!("X11 connection broke ({e}), opening it again"));
                    tries += 1;
                    self.reconnect()?;
                }
                Err(Fail::Broken(e) | Fail::Other(e)) => return Err(err(e)),
            }
        }
    }

    /// Open the display again after the connection broke.
    fn reconnect(&mut self) -> Result<(), String> {
        self.x = open(self.display.as_deref())?;
        self.watch = watch(&self.x)?;
        self.rects.clear();
        Ok(())
    }
}

/// A `GetImage` reply of a `w`×`h` rectangle as a frame.
fn pixels(conn: &RustConnection, reply: GetImageReply, w: u16, h: u16) -> Result<Frame, Fail> {
    let setup = conn.setup();
    let bpp = setup
        .pixmap_formats
        .iter()
        .find(|f| f.depth == reply.depth)
        .map(|f| f.bits_per_pixel);
    if bpp != Some(32) || setup.image_byte_order != ImageOrder::LSB_FIRST {
        return Err(Fail::Other(format!(
            "depth {} is not supported, only 32 bit pixels with the low byte first",
            reply.depth
        )));
    }
    // 32 bits a pixel, least significant byte first: B, G, R and a byte with no meaning.
    let mut bgra = reply.data;
    for px in bgra.as_chunks_mut::<4>().0 {
        px[3] = 0xFF;
    }
    Frame::new(u32::from(w), u32::from(h), bgra).map_err(Fail::Other)
}

/// The damage of the root window, through DAMAGE and XFIXES.
struct Watch {
    damage: damage::Damage,
    /// Where the damage is moved to be read.
    region: xfixes::Region,
    /// Made since the last frame: what was drawn before is not known.
    fresh: bool,
}

/// Watch the root window for damage; `None` when the server lacks DAMAGE or XFIXES, or refuses
/// the watch, and then every frame is captured whole.
fn watch(x: &Display) -> Result<Option<Watch>, String> {
    match try_watch(x) {
        Ok(Some(watch)) => Ok(Some(watch)),
        Ok(None) => {
            crate::log("the X server has no DAMAGE or XFIXES: every frame is captured whole");
            Ok(None)
        }
        Err(Fail::Other(e)) => {
            crate::log(&format!("X11 damage: {e}; every frame is captured whole"));
            Ok(None)
        }
        Err(Fail::Broken(e)) => Err(err(e)),
    }
}

fn try_watch(x: &Display) -> Result<Option<Watch>, Fail> {
    let conn = &x.conn;
    for name in [damage::X11_EXTENSION_NAME, xfixes::X11_EXTENSION_NAME] {
        if conn.extension_information(name)?.is_none() {
            return Ok(None);
        }
    }
    // Both extensions want the client's version before any other request; regions came with
    // XFIXES 2.
    conn.xfixes_query_version(2, 0)?.reply()?;
    conn.damage_query_version(1, 1)?.reply()?;
    let region = conn.generate_id()?;
    conn.xfixes_create_region(region, &[])?.check()?;
    let damage = conn.generate_id()?;
    conn.damage_create(damage, x.root, damage::ReportLevel::NON_EMPTY)?
        .check()?;
    Ok(Some(Watch {
        damage,
        region,
        fresh: true,
    }))
}

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Rect {
    fn new(x: i16, y: i16, w: u16, h: u16) -> Self {
        Self {
            x: x.into(),
            y: y.into(),
            w: w.into(),
            h: h.into(),
        }
    }
}

/// What to capture of a monitor for one frame.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    Whole,
    /// Nothing was damaged.
    Nothing,
    /// These rectangles of the monitor, in its own pixels, on the tile grid.
    Areas(Vec<Rect>),
}

/// Turns the reported damage into what to capture: the whole monitor for the first frame,
/// when asked, after a change of monitor or of its place or size, when the server cannot tell
/// what was damaged, and every [`REFRESH`] frames; otherwise the damaged tiles.
#[derive(Default)]
struct Planner {
    /// The monitor of the last whole frame and its place on the root window.
    last: Option<(u32, Rect)>,
    /// Frames since the last whole one.
    since_whole: u32,
}

impl Planner {
    /// `monitor` and `damage` in root window pixels.
    fn plan(&mut self, id: u32, monitor: Rect, whole: bool, damage: Option<&[Rect]>) -> Plan {
        let due = whole || self.last != Some((id, monitor)) || self.since_whole + 1 >= REFRESH;
        if !due
            && let Some(damage) = damage
            && let Some(areas) = areas(monitor, damage)
        {
            self.since_whole += 1;
            return if areas.is_empty() {
                Plan::Nothing
            } else {
                Plan::Areas(areas)
            };
        }
        self.last = Some((id, monitor));
        self.since_whole = 0;
        Plan::Whole
    }
}

/// The tiles of `monitor` that `damage` touches, as rectangles of the monitor in its own
/// pixels: one for each run of tiles in a tile row, joined with the one of the row above when
/// it has the same columns. `None` when more than half the tiles are touched: one whole image
/// then costs less than many parts.
fn areas(monitor: Rect, damage: &[Rect]) -> Option<Vec<Rect>> {
    let side = i32::from(TILE_SIZE);
    let (cols, rows) = ((monitor.w + side - 1) / side, (monitor.h + side - 1) / side);
    let at = |row: i32, col: i32| (row * cols + col) as usize;
    let mut dirty = vec![false; (cols * rows).max(0) as usize];
    for d in damage {
        // The damage inside the monitor, in the monitor's pixels.
        let x0 = d.x.max(monitor.x) - monitor.x;
        let y0 = d.y.max(monitor.y) - monitor.y;
        let x1 = (d.x + d.w).min(monitor.x + monitor.w) - monitor.x;
        let y1 = (d.y + d.h).min(monitor.y + monitor.h) - monitor.y;
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        for row in y0 / side..=(y1 - 1) / side {
            for col in x0 / side..=(x1 - 1) / side {
                dirty[at(row, col)] = true;
            }
        }
    }
    if dirty.iter().filter(|d| **d).count() * 2 > dirty.len() {
        return None;
    }
    let mut out: Vec<Rect> = Vec::new();
    for row in 0..rows {
        let mut col = 0;
        while col < cols {
            if !dirty[at(row, col)] {
                col += 1;
                continue;
            }
            let first = col;
            while col < cols && dirty[at(row, col)] {
                col += 1;
            }
            let (x, y) = (first * side, row * side);
            let w = (col * side).min(monitor.w) - x;
            let h = (y + side).min(monitor.h) - y;
            match out
                .iter_mut()
                .find(|a| a.x == x && a.w == w && a.y + a.h == y)
            {
                Some(above) => above.h += h,
                None => out.push(Rect { x, y, w, h }),
            }
        }
    }
    Some(out)
}

/// Why a request failed: the connection broke (open it again) or anything else.
enum Fail {
    Broken(String),
    Other(String),
}

impl From<x11rb::errors::ConnectionError> for Fail {
    fn from(e: x11rb::errors::ConnectionError) -> Self {
        Fail::Broken(e.to_string())
    }
}

impl From<ReplyOrIdError> for Fail {
    fn from(e: ReplyOrIdError) -> Self {
        match e {
            ReplyOrIdError::ConnectionError(e) => Fail::Broken(e.to_string()),
            ReplyOrIdError::X11Error(e) => Fail::Other(format!("{:?} error", e.error_kind)),
            ReplyOrIdError::IdsExhausted => Fail::Other("no X ids left".into()),
        }
    }
}

impl From<ReplyError> for Fail {
    fn from(e: ReplyError) -> Self {
        match e {
            ReplyError::ConnectionError(e) => Fail::Broken(e.to_string()),
            ReplyError::X11Error(e) => Fail::Other(format!("{:?} error", e.error_kind)),
        }
    }
}

impl Capturer for X11Screen {
    fn monitors(&mut self) -> Result<Vec<Monitor>, String> {
        match self.list() {
            Ok(list) => Ok(list),
            Err(Fail::Broken(e)) => {
                crate::log(&format!("X11 connection broke ({e}), opening it again"));
                self.reconnect()?;
                self.list().map_err(|f| match f {
                    Fail::Broken(e) | Fail::Other(e) => err(e),
                })
            }
            Err(Fail::Other(e)) => Err(err(e)),
        }
    }

    fn capture(&mut self, id: u32) -> Result<Frame, String> {
        self.retry(|screen| screen.grab(id))
    }

    fn changes(&mut self, id: u32, whole: bool) -> Result<Changes, String> {
        self.retry(|screen| screen.grab_changes(id, whole))
    }
}

/// Input through XTEST.
pub struct X11Input {
    x: Display,
    keys: HashMap<u32, u8>,
}

impl X11Input {
    pub fn connect(display: Option<&str>) -> Result<Self, String> {
        let x = open(display)?;
        if x.conn
            .extension_information(xtest::X11_EXTENSION_NAME)
            .map_err(err)?
            .is_none()
        {
            return Err("X11: the server has no XTEST extension".into());
        }
        let mut input = Self {
            x,
            keys: HashMap::new(),
        };
        input.load_keys()?;
        Ok(input)
    }

    /// Keysym to keycode, from the server's keyboard map; the first column wins.
    fn load_keys(&mut self) -> Result<(), String> {
        let setup = self.x.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let map = self
            .x
            .conn
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        let per = usize::from(map.keysyms_per_keycode);
        self.keys.clear();
        if per == 0 {
            return Ok(());
        }
        for column in 0..per {
            for (i, syms) in map.keysyms.chunks(per).enumerate() {
                if let Some(&sym) = syms.get(column)
                    && sym != 0
                {
                    self.keys.entry(sym).or_insert(min + i as u8);
                }
            }
        }
        Ok(())
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), String> {
        self.x
            .conn
            .xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, self.x.root, x, y, 0)
            .map_err(err)?;
        Ok(())
    }

    fn flush(&self) -> Result<(), String> {
        self.x.conn.flush().map_err(err)
    }

    /// The layout's first two columns, and the key codes that have no keysym at all.
    fn layout(&self) -> Result<(Layout, Vec<u8>, u8), String> {
        let setup = self.x.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let map = self
            .x
            .conn
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        let per = map.keysyms_per_keycode;
        let mut layout = Layout::new();
        let mut spares = Vec::new();
        if per == 0 {
            return Ok((layout, spares, per));
        }
        for column in 0..2 {
            for (i, syms) in map.keysyms.chunks(usize::from(per)).enumerate() {
                if let Some(&sym) = syms.get(column)
                    && sym != 0
                {
                    layout.entry(sym).or_insert((min + i as u8, column == 1));
                }
            }
        }
        // From the top: high codes are the least likely to be taken by a keyboard.
        for (i, syms) in map.keysyms.chunks(usize::from(per)).enumerate().rev() {
            if syms.iter().all(|&s| s == 0) {
                spares.push(min + i as u8);
            }
            if spares.len() == SPARE_KEYS {
                break;
            }
        }
        Ok((layout, spares, per))
    }

    /// Give `keys` their keysyms (0 takes them back) and wait until the server has them.
    fn remap(&self, keys: &[(u8, u32)], per: u8) -> Result<(), String> {
        for &(code, sym) in keys {
            let mut syms = vec![0u32; usize::from(per.max(2))];
            syms[0] = sym;
            syms[1] = sym;
            self.x
                .conn
                .change_keyboard_mapping(1, code, per.max(2), &syms)
                .map_err(err)?;
        }
        self.x
            .conn
            .get_input_focus()
            .map_err(err)?
            .reply()
            .map_err(err)?;
        Ok(())
    }

    fn tap(&self, code: u8, shift: Option<u8>) -> Result<(), String> {
        if let Some(s) = shift {
            self.fake(xproto::KEY_PRESS_EVENT, s, 0, 0)?;
        }
        self.fake(xproto::KEY_PRESS_EVENT, code, 0, 0)?;
        self.fake(xproto::KEY_RELEASE_EVENT, code, 0, 0)?;
        if let Some(s) = shift {
            self.fake(xproto::KEY_RELEASE_EVENT, s, 0, 0)?;
        }
        Ok(())
    }

    fn type_steps(&mut self, steps: &[TextStep], borrowed: &mut Vec<u8>) -> Result<(), String> {
        let (mut layout, spares, per) = self.layout()?;
        let shift = layout.get(&keysym(Key::Shift(Side::Left))).map(|k| k.0);
        // Without a Shift key, the second column cannot be typed: those characters borrow keys.
        if shift.is_none() {
            layout.retain(|_, k| !k.1);
        }
        for step in steps {
            let chars = match step {
                TextStep::Enter | TextStep::Tab => {
                    let key = if *step == TextStep::Enter {
                        Key::Enter
                    } else {
                        Key::Tab
                    };
                    let code = layout
                        .get(&keysym(key))
                        .ok_or_else(|| format!("X11: no key for {key:?}"))?
                        .0;
                    self.tap(code, None)?;
                    continue;
                }
                TextStep::Chars(chars) => chars,
            };
            for typing in plan_chars(chars, &layout, &spares)? {
                match typing {
                    XTyping::Key { code, shift: up } => {
                        self.tap(code, if up { shift } else { None })?;
                    }
                    XTyping::Remap(keys) => {
                        // The keys of the batch before must be read with their keysyms.
                        self.flush()?;
                        std::thread::sleep(REMAP_PAUSE);
                        for &(code, _) in &keys {
                            if !borrowed.contains(&code) {
                                borrowed.push(code);
                            }
                        }
                        self.remap(&keys, per)?;
                        std::thread::sleep(REMAP_PAUSE);
                    }
                }
            }
        }
        self.flush()
    }

    /// The text of the CLIPBOARD selection as UTF-8, asked of its owner once.
    fn read_clipboard(&self) -> Result<Option<String>, String> {
        let conn = &self.x.conn;
        let atom = |name: &[u8]| -> Result<u32, String> {
            Ok(conn
                .intern_atom(false, name)
                .map_err(err)?
                .reply()
                .map_err(err)?
                .atom)
        };
        let (clipboard, utf8, property) = (
            atom(b"CLIPBOARD")?,
            atom(b"UTF8_STRING")?,
            atom(b"DEVICEMESH_CLIPBOARD")?,
        );
        let window = conn.generate_id().map_err(err)?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            self.x.root,
            0,
            0,
            1,
            1,
            0,
            xproto::WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &xproto::CreateWindowAux::new(),
        )
        .map_err(err)?;
        let read = self.read_selection(window, clipboard, utf8, property);
        let _ = conn.destroy_window(window);
        let _ = conn.flush();
        read
    }

    fn read_selection(
        &self,
        window: Window,
        selection: u32,
        target: u32,
        property: u32,
    ) -> Result<Option<String>, String> {
        let conn = &self.x.conn;
        conn.convert_selection(window, selection, target, property, x11rb::CURRENT_TIME)
            .map_err(err)?;
        conn.flush().map_err(err)?;
        let started = std::time::Instant::now();
        let got = loop {
            match conn.poll_for_event().map_err(err)? {
                Some(Event::SelectionNotify(e)) if e.requestor == window => break e.property,
                Some(_) => {}
                None if started.elapsed() >= CLIPBOARD_WAIT => {
                    return Err("X11: the clipboard's owner did not answer".into());
                }
                None => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        };
        // No owner, or it has no text.
        if got == x11rb::NONE {
            return Ok(None);
        }
        // UTF-8 bytes of the limit, in 32-bit units.
        let units = (4 * devicemesh_protocol::MAX_TEXT_CHARS as u32 + 4) / 4;
        let reply = conn
            .get_property(true, window, property, xproto::AtomEnum::ANY, 0, units)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        if reply.type_ == self.atom_incr()? {
            return Err("X11: the clipboard's text is too large to read at once".into());
        }
        if reply.value.is_empty() {
            return Ok(None);
        }
        Ok(Some(String::from_utf8_lossy(&reply.value).into_owned()))
    }

    fn atom_incr(&self) -> Result<u32, String> {
        Ok(self
            .x
            .conn
            .intern_atom(false, b"INCR")
            .map_err(err)?
            .reply()
            .map_err(err)?
            .atom)
    }
}

/// Free key codes borrowed at once to type characters that no key of the layout gives.
const SPARE_KEYS: usize = 8;
/// After the borrowed keys get their characters, programs read the new keyboard map first.
const REMAP_PAUSE: std::time::Duration = std::time::Duration::from_millis(10);
/// How long the clipboard's owner may take to answer.
const CLIPBOARD_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// The X keysym of a character: Latin-1 keysyms are the character's code, the others are the
/// Unicode keysyms (0x0100_0000 plus the code point).
pub fn char_keysym(c: char) -> u32 {
    match u32::from(c) {
        cp @ (0x20..=0x7E | 0xA0..=0xFF) => cp,
        cp => 0x0100_0000 + cp,
    }
}

/// Where the layout has a keysym: its key code, and whether Shift goes with it (the second
/// column of the keyboard map).
pub type Layout = HashMap<u32, (u8, bool)>;

/// One step of typing on X11.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XTyping {
    /// Press and release this key, with Shift held when `shift`.
    Key { code: u8, shift: bool },
    /// Give these free keys these keysyms before the keys that follow.
    Remap(Vec<(u8, u32)>),
}

/// How to type `chars` on a layout: a key of the layout where one gives the character (with
/// Shift for the second column), otherwise one of the `spares`, given that character first. The
/// spares are reused in batches, so a text of many such characters needs few remaps.
pub fn plan_chars(chars: &str, layout: &Layout, spares: &[u8]) -> Result<Vec<XTyping>, String> {
    let mut out = Vec::new();
    let mut batch: Vec<XTyping> = Vec::new();
    let mut given: Vec<(u8, u32)> = Vec::new();
    for c in chars.chars() {
        let sym = char_keysym(c);
        let key = if let Some(&(code, shift)) = layout.get(&sym) {
            XTyping::Key { code, shift }
        } else if let Some(&(code, _)) = given.iter().find(|(_, s)| *s == sym) {
            XTyping::Key { code, shift: false }
        } else {
            if spares.is_empty() {
                return Err(format!("X11: no free key to type {c:?}"));
            }
            if given.len() == spares.len().min(SPARE_KEYS) {
                out.push(XTyping::Remap(std::mem::take(&mut given)));
                out.append(&mut batch);
            }
            let code = spares[given.len()];
            given.push((code, sym));
            XTyping::Key { code, shift: false }
        };
        batch.push(key);
    }
    if !given.is_empty() {
        out.push(XTyping::Remap(given));
    }
    out.append(&mut batch);
    Ok(out)
}

/// The X keysym of a key.
pub fn keysym(key: Key) -> u32 {
    match key {
        // Latin-1 keysyms are the character's code.
        Key::Char(c) => u32::from(c),
        Key::Enter => 0xFF0D,
        Key::Escape => 0xFF1B,
        Key::Backspace => 0xFF08,
        Key::Tab => 0xFF09,
        Key::Space => 0x20,
        Key::CapsLock => 0xFFE5,
        Key::F(n) => 0xFFBE + u32::from(n.saturating_sub(1)),
        Key::PrintScreen => 0xFF61,
        Key::ScrollLock => 0xFF14,
        Key::Pause => 0xFF13,
        Key::Insert => 0xFF63,
        Key::Home => 0xFF50,
        Key::PageUp => 0xFF55,
        Key::Delete => 0xFFFF,
        Key::End => 0xFF57,
        Key::PageDown => 0xFF56,
        Key::Right => 0xFF53,
        Key::Left => 0xFF51,
        Key::Down => 0xFF54,
        Key::Up => 0xFF52,
        Key::NumLock => 0xFF7F,
        Key::Shift(Side::Left) => 0xFFE1,
        Key::Shift(Side::Right) => 0xFFE2,
        Key::Control(Side::Left) => 0xFFE3,
        Key::Control(Side::Right) => 0xFFE4,
        Key::Alt(Side::Left) => 0xFFE9,
        Key::Alt(Side::Right) => 0xFFEA,
        Key::Meta(Side::Left) => 0xFFEB,
        Key::Meta(Side::Right) => 0xFFEC,
    }
}

/// X pointer buttons: 4 and 5 turn the wheel up and down, 6 and 7 scroll left and right.
fn button_number(button: Button) -> u8 {
    match button {
        Button::Left => 1,
        Button::Middle => 2,
        Button::Right => 3,
    }
}

impl InputSink for X11Input {
    fn mouse_move(&mut self, x: i32, y: i32) -> Result<(), String> {
        let clamp = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        self.fake(xproto::MOTION_NOTIFY_EVENT, 0, clamp(x), clamp(y))?;
        self.flush()
    }

    fn button(&mut self, button: Button, down: bool) -> Result<(), String> {
        let kind = if down {
            xproto::BUTTON_PRESS_EVENT
        } else {
            xproto::BUTTON_RELEASE_EVENT
        };
        self.fake(kind, button_number(button), 0, 0)?;
        self.flush()
    }

    fn wheel(&mut self, dx: i32, dy: i32) -> Result<(), String> {
        let vertical = if dy > 0 { 4 } else { 5 };
        let horizontal = if dx > 0 { 6 } else { 7 };
        for (button, n) in [(vertical, dy), (horizontal, dx)] {
            for _ in 0..n.unsigned_abs().min(100) {
                self.fake(xproto::BUTTON_PRESS_EVENT, button, 0, 0)?;
                self.fake(xproto::BUTTON_RELEASE_EVENT, button, 0, 0)?;
            }
        }
        self.flush()
    }

    fn key(&mut self, key: Key, down: bool) -> Result<(), String> {
        let sym = keysym(key);
        if !self.keys.contains_key(&sym) {
            // The keyboard map may have changed since the stream started.
            self.load_keys()?;
        }
        let Some(&code) = self.keys.get(&sym) else {
            return Err(format!("X11: no key gives keysym {sym:#x} ({key:?})"));
        };
        let kind = if down {
            xproto::KEY_PRESS_EVENT
        } else {
            xproto::KEY_RELEASE_EVENT
        };
        self.fake(kind, code, 0, 0)?;
        self.flush()
    }

    /// Each character through a key that gives it: the layout's own, or a free key that gets the
    /// character's keysym for the moment, the way on-screen keyboards type, so any layout and any
    /// language works. The borrowed keys go back to no keysym at the end.
    fn type_text(&mut self, steps: &[TextStep]) -> Result<(), TextFail> {
        let mut borrowed = Vec::new();
        let typed = self.type_steps(steps, &mut borrowed);
        if !borrowed.is_empty() {
            // The last keys are read with their keysyms before the keys go back.
            std::thread::sleep(REMAP_PAUSE * 3);
            let back: Vec<(u8, u32)> = borrowed.iter().map(|&c| (c, 0)).collect();
            let per = self.layout().map_or(2, |l| l.2);
            if let Err(e) = self.remap(&back, per) {
                crate::log(&format!("X11: giving the borrowed keys back: {e}"));
            }
            // The keyboard map changed and changed back.
            let _ = self.load_keys();
        }
        typed.map_err(TextFail::Failed)
    }

    fn clipboard(&mut self) -> Result<Option<String>, TextFail> {
        self.read_clipboard().map_err(TextFail::Failed)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::keys::from_hid;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use x11rb::wrapper::ConnectionExt as _;

    #[test]
    fn keysyms_of_the_named_keys() {
        assert_eq!(keysym(Key::Char('a')), 0x61);
        assert_eq!(keysym(Key::Char('/')), 0x2F);
        assert_eq!(keysym(Key::F(1)), 0xFFBE);
        assert_eq!(keysym(Key::F(12)), 0xFFC9);
        assert_eq!(keysym(Key::F(24)), 0xFFD5);
        assert_eq!(keysym(Key::Left), 0xFF51);
        assert_eq!(keysym(Key::Meta(Side::Left)), 0xFFEB);
        let mut seen = HashMap::new();
        for code in 0..=0xFFu16 {
            if let Some(key) = from_hid(code)
                && let Some(other) = seen.insert(keysym(key), key)
            {
                panic!("{key:?} and {other:?} share a keysym");
            }
        }
    }

    /// An Xvfb server on a free display, stopped on drop.
    struct Xvfb {
        child: Child,
        display: String,
    }

    impl Drop for Xvfb {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// `None` when Xvfb is not installed or does not come up.
    fn xvfb() -> Option<Xvfb> {
        xvfb_with(&[])
    }

    /// Xvfb with more arguments, like `-extension DAMAGE` to turn one off.
    fn xvfb_with(extra: &[&str]) -> Option<Xvfb> {
        // One server comes up at a time, so tests that run at once pick different displays
        // (a server makes its lock file only when it starts).
        static STARTING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = STARTING.lock().unwrap_or_else(|e| e.into_inner());
        let base = 100 + std::process::id() % 700;
        let n = (base..base + 50).find(|n| {
            !Path::new(&format!("/tmp/.X{n}-lock")).exists()
                && !Path::new(&format!("/tmp/.X11-unix/X{n}")).exists()
        })?;
        let child = Command::new("Xvfb")
            .args([
                &format!(":{n}"),
                "-screen",
                "0",
                "320x240x24",
                "-nolisten",
                "tcp",
                // Without it the server resets when the probe connection below closes, and the
                // test's own connection can meet that reset ("Connection reset by peer").
                "-noreset",
            ])
            .args(extra)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let server = Xvfb {
            child,
            display: format!(":{n}"),
        };
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if x11rb::connect(Some(&server.display)).is_ok() {
                return Some(server);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    }

    #[test]
    fn characters_map_to_latin1_or_unicode_keysyms() {
        assert_eq!(char_keysym('a'), 0x61);
        assert_eq!(char_keysym('~'), 0x7E);
        assert_eq!(char_keysym('ü'), 0xFC);
        assert_eq!(char_keysym('ö'), 0xF6);
        assert_eq!(char_keysym('ç'), 0xE7);
        // Azerbaijani letters outside Latin-1, and Cyrillic: Unicode keysyms.
        assert_eq!(char_keysym('ə'), 0x0100_0259);
        assert_eq!(char_keysym('Ə'), 0x0100_018F);
        assert_eq!(char_keysym('ş'), 0x0100_015F);
        assert_eq!(char_keysym('ğ'), 0x0100_011F);
        assert_eq!(char_keysym('ı'), 0x0100_0131);
        assert_eq!(char_keysym('Ж'), 0x0100_0416);
        assert_eq!(char_keysym('😀'), 0x0101_F600);
    }

    #[test]
    fn a_text_types_through_the_layout_and_borrows_free_keys_for_the_rest() {
        // A US layout: a on 38, A with Shift; ü only on a German key, 34, with Shift as Ü.
        let layout: Layout = [
            (0x61, (38, false)),
            (0x41, (38, true)),
            (0x20, (65, false)),
            (0xFC, (34, false)),
        ]
        .into();
        let key = |code, shift| XTyping::Key { code, shift };
        assert_eq!(
            plan_chars("aA ü", &layout, &[250]).unwrap(),
            vec![
                key(38, false),
                key(38, true),
                key(65, false),
                key(34, false)
            ]
        );
        // ə, ş and ğ borrow free keys; a second ə reuses its key.
        assert_eq!(
            plan_chars("əaşə", &layout, &[250, 249]).unwrap(),
            vec![
                XTyping::Remap(vec![(250, 0x0100_0259), (249, 0x0100_015F)]),
                key(250, false),
                key(38, false),
                key(249, false),
                key(250, false),
            ]
        );
        // More different characters than free keys: one batch after another.
        assert_eq!(
            plan_chars("əşğ", &layout, &[250, 249]).unwrap(),
            vec![
                XTyping::Remap(vec![(250, 0x0100_0259), (249, 0x0100_015F)]),
                key(250, false),
                key(249, false),
                XTyping::Remap(vec![(250, 0x0100_011F)]),
                key(250, false),
            ]
        );
        // Without a free key, only what the layout has.
        assert!(plan_chars("aa", &layout, &[]).is_ok());
        assert!(plan_chars("aı", &layout, &[]).is_err());
        // Many Cyrillic letters need few remaps.
        let text = "Привет, как дела? Всё хорошо.";
        let plan = plan_chars(text, &layout, &(240..248).collect::<Vec<u8>>()).unwrap();
        let remaps = plan
            .iter()
            .filter(|t| matches!(t, XTyping::Remap(_)))
            .count();
        let keys = plan
            .iter()
            .filter(|t| matches!(t, XTyping::Key { .. }))
            .count();
        assert_eq!(keys, text.chars().count());
        assert!(remaps <= 3, "{remaps} remaps");
    }

    /// The real typing on Xvfb: the keys the server gets, and the keyboard map after.
    #[test]
    fn xvfb_types_azerbaijani_letters_and_gives_the_borrowed_keys_back() {
        let Some(server) = xvfb() else {
            eprintln!("Xvfb not available: skipped");
            return;
        };
        let (conn, screen) = x11rb::connect(Some(&server.display)).unwrap();
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id().unwrap();
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            320,
            240,
            0,
            xproto::WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &xproto::CreateWindowAux::new().event_mask(xproto::EventMask::KEY_PRESS),
        )
        .unwrap();
        conn.map_window(window).unwrap();
        conn.set_input_focus(xproto::InputFocus::PARENT, window, x11rb::CURRENT_TIME)
            .unwrap();
        conn.get_input_focus().unwrap().reply().unwrap();

        let mut input = X11Input::connect(Some(&server.display)).unwrap();
        let (layout, spares, _) = input.layout().unwrap();
        if spares.is_empty() {
            eprintln!("this Xvfb keymap has no free key: skipped");
            return;
        }
        let before = input.layout().unwrap();
        let steps = crate::input::text_steps("aAə\nş");
        input.type_text(&steps).unwrap();
        // The borrowed keys have no keysym again, and the layout is as before.
        assert_eq!(input.layout().unwrap(), before);

        let mut presses = Vec::new();
        let started = std::time::Instant::now();
        while presses.len() < 6 && started.elapsed() < Duration::from_secs(5) {
            match conn.poll_for_event().unwrap() {
                Some(Event::KeyPress(e)) => presses.push(e.detail),
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        let code = |sym: u32| layout[&sym].0;
        let shift = code(0xFFE1);
        assert_eq!(
            presses,
            vec![
                code(0x61),
                shift,
                code(0x61),
                spares[0],
                code(0xFF0D),
                // A new run starts with the first free key again.
                spares[0],
            ]
        );
    }

    /// The clipboard of an Xvfb, owned by another program that answers with UTF-8.
    #[test]
    fn xvfb_reads_the_clipboard_text_of_its_owner() {
        let Some(server) = xvfb() else {
            eprintln!("Xvfb not available: skipped");
            return;
        };
        let input = X11Input::connect(Some(&server.display)).unwrap();
        // Nobody owns the clipboard yet.
        assert_eq!(input.read_clipboard(), Ok(None));

        let text = "Mətn: ə, ş, ğ, ı\nПривет";
        let (conn, screen) = x11rb::connect(Some(&server.display)).unwrap();
        let root = conn.setup().roots[screen].root;
        let owner = conn.generate_id().unwrap();
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            owner,
            root,
            0,
            0,
            1,
            1,
            0,
            xproto::WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &xproto::CreateWindowAux::new(),
        )
        .unwrap();
        let atom = |n: &[u8]| conn.intern_atom(false, n).unwrap().reply().unwrap().atom;
        let clipboard = atom(b"CLIPBOARD");
        conn.set_selection_owner(owner, clipboard, x11rb::CURRENT_TIME)
            .unwrap();
        // The server has the owner before the helper asks.
        let got = conn
            .get_selection_owner(clipboard)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(got.owner, owner);
        let answer = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            while started.elapsed() < Duration::from_secs(5) {
                let Some(Event::SelectionRequest(r)) = conn.poll_for_event().unwrap() else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                conn.change_property8(
                    xproto::PropMode::REPLACE,
                    r.requestor,
                    r.property,
                    r.target,
                    text.as_bytes(),
                )
                .unwrap()
                .check()
                .unwrap();
                let notify = xproto::SelectionNotifyEvent {
                    response_type: xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: r.time,
                    requestor: r.requestor,
                    selection: r.selection,
                    target: r.target,
                    property: r.property,
                };
                // Checked: the server has both before this connection closes.
                conn.send_event(false, r.requestor, xproto::EventMask::NO_EVENT, notify)
                    .unwrap()
                    .check()
                    .unwrap();
                conn.flush().unwrap();
                return;
            }
        });
        assert_eq!(input.read_clipboard(), Ok(Some(text.to_owned())));
        answer.join().unwrap();
    }

    /// The real backend on Xvfb, where it is installed (the CI image has it).
    #[test]
    fn xvfb_lists_captures_and_moves_the_pointer() {
        let Some(server) = xvfb() else {
            eprintln!("Xvfb not available: skipped");
            return;
        };
        let mut screen = X11Screen::connect(Some(&server.display)).unwrap();
        let monitors = screen.monitors().unwrap();
        assert!(!monitors.is_empty());
        let m = &monitors[0];
        assert_eq!((m.x, m.y, m.width, m.height), (0, 0, 320, 240));
        let frame = screen.capture(m.id).unwrap();
        assert_eq!((frame.width, frame.height), (320, 240));
        assert!(frame.bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 0xFF));
        assert!(screen.capture(m.id + 1000).is_err());

        let mut input = X11Input::connect(Some(&server.display)).unwrap();
        input.mouse_move(17, 23).unwrap();
        let pointer = input
            .x
            .conn
            .query_pointer(input.x.root)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!((pointer.root_x, pointer.root_y), (17, 23));
        input.key(Key::Char('a'), true).unwrap();
        input.key(Key::Char('a'), false).unwrap();
        input.key(Key::Shift(Side::Left), true).unwrap();
        input.key(Key::Shift(Side::Left), false).unwrap();
        input.button(Button::Left, true).unwrap();
        input.button(Button::Left, false).unwrap();
        input.wheel(1, -2).unwrap();
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    /// A 320x240 monitor at (100, 50) on the root window: 5×4 tiles, the last row 48 high.
    const M: Rect = Rect {
        x: 100,
        y: 50,
        w: 320,
        h: 240,
    };

    #[test]
    fn no_damage_captures_nothing_after_the_whole_first_frame() {
        let mut planner = Planner::default();
        assert_eq!(planner.plan(1, M, false, Some(&[])), Plan::Whole);
        for _ in 0..5 {
            assert_eq!(planner.plan(1, M, false, Some(&[])), Plan::Nothing);
        }
        // Damage only outside the monitor (another monitor): nothing either.
        let elsewhere = [
            rect(0, 0, 100, 400),
            rect(420, 50, 10, 10),
            rect(100, 290, 5, 5),
        ];
        assert_eq!(planner.plan(1, M, false, Some(&elsewhere)), Plan::Nothing);
    }

    #[test]
    fn damage_in_one_region_captures_only_its_tiles() {
        let mut planner = Planner::default();
        planner.plan(1, M, false, None);
        // Root (170, 60), 5x5: monitor (70, 10), in the tile at column 1, row 0.
        let one = [rect(170, 60, 5, 5)];
        assert_eq!(
            planner.plan(1, M, false, Some(&one)),
            Plan::Areas(vec![rect(64, 0, 64, 64)])
        );
        // Across the corner of four tiles: one rectangle of 2×2 tiles.
        let corner = [rect(100 + 120, 50 + 60, 20, 20)];
        assert_eq!(
            planner.plan(1, M, false, Some(&corner)),
            Plan::Areas(vec![rect(64, 0, 128, 128)])
        );
        // The bottom right corner, partly beyond the monitor: the smaller edge tile.
        let edge = [rect(100 + 300, 50 + 230, 50, 50)];
        assert_eq!(
            planner.plan(1, M, false, Some(&edge)),
            Plan::Areas(vec![rect(256, 192, 64, 48)])
        );
        // Two separate places in one row and one below: three rectangles, the tiles with the
        // same columns joined.
        let two = [
            rect(100, 50, 1, 1),
            rect(100 + 200, 50, 1, 1),
            rect(100 + 200, 50 + 64, 1, 1),
        ];
        assert_eq!(
            planner.plan(1, M, false, Some(&two)),
            Plan::Areas(vec![rect(0, 0, 64, 64), rect(192, 0, 64, 128)])
        );
    }

    #[test]
    fn without_damage_from_the_server_every_frame_is_whole() {
        let mut planner = Planner::default();
        for _ in 0..3 {
            assert_eq!(planner.plan(1, M, false, None), Plan::Whole);
        }
    }

    #[test]
    fn a_whole_frame_comes_every_refresh_frames_and_when_asked_or_moved() {
        let mut planner = Planner::default();
        assert_eq!(planner.plan(1, M, false, Some(&[])), Plan::Whole);
        for _ in 1..REFRESH {
            assert_eq!(planner.plan(1, M, false, Some(&[])), Plan::Nothing);
        }
        assert_eq!(planner.plan(1, M, false, Some(&[])), Plan::Whole);
        assert_eq!(planner.plan(1, M, false, Some(&[])), Plan::Nothing);
        // Asked for, another monitor, the same monitor moved or resized.
        assert_eq!(planner.plan(1, M, true, Some(&[])), Plan::Whole);
        assert_eq!(planner.plan(2, M, false, Some(&[])), Plan::Whole);
        let moved = rect(0, 0, 320, 240);
        assert_eq!(planner.plan(2, moved, false, Some(&[])), Plan::Whole);
        assert_eq!(planner.plan(2, moved, false, Some(&[])), Plan::Nothing);
        // More than half the tiles damaged: one whole image, which also restarts the count.
        let most = [rect(0, 0, 320, 160)];
        assert_eq!(planner.plan(2, moved, false, Some(&most)), Plan::Whole);
        let half = [rect(0, 0, 320, 128)];
        assert!(matches!(
            planner.plan(2, moved, false, Some(&half)),
            Plan::Areas(_)
        ));
    }

    /// Draw a `w`×`h` square of `fill` at (x, y) of `window` on another connection, and wait
    /// until the server did.
    fn draw(display: &str, window: Option<Window>, x: i16, y: i16, w: u16, h: u16, fill: u8) {
        let (conn, n) = x11rb::connect(Some(display)).unwrap();
        let screen = &conn.setup().roots[n];
        let gc = conn.generate_id().unwrap();
        let target = window.unwrap_or(screen.root);
        conn.create_gc(gc, target, &xproto::CreateGCAux::new())
            .unwrap();
        let data = vec![fill; usize::from(w) * usize::from(h) * 4];
        conn.put_image(
            ImageFormat::Z_PIXMAP,
            target,
            gc,
            w,
            h,
            x,
            y,
            0,
            screen.root_depth,
            &data,
        )
        .unwrap();
        conn.get_input_focus().unwrap().reply().unwrap();
    }

    /// `changes` until it gives parts, a few times, since the damage event comes on its own.
    fn parts_after_damage(screen: &mut X11Screen, id: u32) -> Vec<Part> {
        for _ in 0..50 {
            match screen.changes(id, false).unwrap() {
                Changes::Parts(parts) if parts.is_empty() => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Changes::Parts(parts) => return parts,
                Changes::Whole(_) => panic!("a whole frame, not the damaged parts"),
            }
        }
        panic!("no damage reported");
    }

    #[test]
    fn xvfb_damage_captures_only_what_was_drawn() {
        let Some(server) = xvfb() else {
            eprintln!("Xvfb not available: skipped");
            return;
        };
        let mut screen = X11Screen::connect(Some(&server.display)).unwrap();
        assert!(screen.tracks_damage());
        let id = screen.monitors().unwrap()[0].id;
        assert!(matches!(screen.changes(id, false).unwrap(), Changes::Whole(f) if f.width == 320));
        // Nothing drawn: nothing captured.
        assert_eq!(
            screen.changes(id, false).unwrap(),
            Changes::Parts(Vec::new())
        );

        // A square on the root window at (70, 10): the tile at (64, 0), with its pixels.
        draw(&server.display, None, 70, 10, 5, 5, 0x40);
        let parts = parts_after_damage(&mut screen, id);
        assert_eq!(parts.len(), 1);
        let p = &parts[0];
        assert_eq!((p.x, p.y, p.pixels.width, p.pixels.height), (64, 0, 64, 64));
        let at = |x: usize, y: usize| &p.pixels.bgra[(y * 64 + x) * 4..][..4];
        assert_eq!(at(70 - 64, 10), &[0x40, 0x40, 0x40, 0xFF]);
        assert_ne!(at(0, 0), &[0x40, 0x40, 0x40, 0xFF]);
        assert_eq!(
            screen.changes(id, false).unwrap(),
            Changes::Parts(Vec::new())
        );

        // Drawing in a child window is damage of the root too.
        let (conn, n) = x11rb::connect(Some(&server.display)).unwrap();
        let root = conn.setup().roots[n].root;
        let child = conn.generate_id().unwrap();
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            child,
            root,
            200,
            150,
            50,
            50,
            0,
            xproto::WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &xproto::CreateWindowAux::new(),
        )
        .unwrap();
        conn.map_window(child).unwrap();
        conn.get_input_focus().unwrap().reply().unwrap();
        // Mapping drew nothing (no background); empty what it may have damaged.
        let _ = screen.changes(id, false).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let _ = screen.changes(id, false).unwrap();
        draw(&server.display, Some(child), 10, 10, 4, 4, 0x80);
        let parts = parts_after_damage(&mut screen, id);
        let covers = parts.iter().any(|p| {
            (p.x..p.x + p.pixels.width).contains(&210)
                && (p.y..p.y + p.pixels.height).contains(&160)
        });
        assert!(
            covers,
            "{:?}",
            parts.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>()
        );

        // A whole frame every REFRESH frames, also with nothing drawn.
        let mut wholes = 0;
        for _ in 0..REFRESH {
            if matches!(screen.changes(id, false).unwrap(), Changes::Whole(_)) {
                wholes += 1;
            }
        }
        assert_eq!(wholes, 1);
        assert!(matches!(
            screen.changes(id, true).unwrap(),
            Changes::Whole(_)
        ));
    }

    #[test]
    fn xvfb_parts_rebuild_exactly_what_a_whole_capture_shows() {
        let Some(server) = xvfb() else {
            eprintln!("Xvfb not available: skipped");
            return;
        };
        let mut screen = X11Screen::connect(Some(&server.display)).unwrap();
        let id = screen.monitors().unwrap()[0].id;
        let Changes::Whole(mut frame) = screen.changes(id, false).unwrap() else {
            panic!("the first frame is whole");
        };
        let mut rng = 0x2545_f491_4f6c_dd1du64;
        let mut next = |n: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng % n
        };
        // Small squares anywhere, some across the screen edge, one or two between frames: after
        // each frame, the frame rebuilt from the parts must be what the screen shows.
        let mut with_parts = 0;
        for i in 0..400 {
            let (w, h) = (1 + next(40) as u16, 1 + next(40) as u16);
            let (x, y) = (next(330) as i16 - 5, next(250) as i16 - 5);
            draw(&server.display, None, x, y, w, h, next(256) as u8);
            if i % 2 == 0 && next(2) == 0 {
                continue;
            }
            // A round trip on the screen's connection: the damage event, which the server sent
            // before this reply, has been read.
            screen.x.conn.get_input_focus().unwrap().reply().unwrap();
            match screen.changes(id, false).unwrap() {
                Changes::Whole(whole) => frame = whole,
                Changes::Parts(parts) => {
                    with_parts += usize::from(!parts.is_empty());
                    for p in parts {
                        let (pw, ph) = (p.pixels.width as usize, p.pixels.height as usize);
                        for row in 0..ph {
                            let dst = ((p.y as usize + row) * 320 + p.x as usize) * 4;
                            frame.bgra[dst..dst + pw * 4]
                                .copy_from_slice(&p.pixels.bgra[row * pw * 4..][..pw * 4]);
                        }
                    }
                }
            }
            assert!(frame == screen.capture(id).unwrap(), "frame {i} differs");
        }
        assert!(with_parts > 100, "only {with_parts} frames with parts");
    }

    #[test]
    fn xvfb_without_damage_captures_every_frame_whole() {
        let Some(server) = xvfb_with(&["-extension", "DAMAGE"]) else {
            eprintln!("Xvfb not available: skipped");
            return;
        };
        let mut screen = X11Screen::connect(Some(&server.display)).unwrap();
        assert!(!screen.tracks_damage());
        let id = screen.monitors().unwrap()[0].id;
        for _ in 0..3 {
            assert!(matches!(
                screen.changes(id, false).unwrap(),
                Changes::Whole(_)
            ));
        }
    }
}
