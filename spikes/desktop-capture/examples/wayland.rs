//! ADR 0028, Plan step 1: the ScreenCast and RemoteDesktop portals with PipeWire frames.
//!
//! Linux only. Run in `spikes/desktop-capture` inside a Wayland session that has
//! `xdg-desktop-portal` and a backend (GNOME, KDE or wlr):
//! `cargo run --release --locked --example wayland -- [OPTIONS]`.
//! `wayland-headless.sh` runs it on a headless sway.
//!
//! Options:
//! - `--frames N`: frames to read (default 60).
//! - `--fps N`: the highest frame rate to ask for (default 15).
//! - `--timeout S`: seconds to wait for the frames (default 30).
//! - `--token-file PATH`: read a restore token from PATH if it exists, pass it to the portal,
//!   and write the new token there. Without it no token is kept.
//! - `--remote-desktop`: open a RemoteDesktop session (keyboard and pointer) with ScreenCast
//!   sources on the same session, and send one absolute pointer motion to the middle of the
//!   first stream.
//!
//! Prints one `key: value` line per fact. A failing step prints `error` with the portal's
//! message; the exit code is 1 then.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This example needs Linux with xdg-desktop-portal.");
}

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    match linux::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            println!("error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use ashpd::desktop::PersistMode;
    use ashpd::desktop::Session;
    use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
    use ashpd::desktop::screencast::{
        CursorMode, IsScreencastSession, Screencast, SelectSourcesOptions, SourceType, Stream,
    };
    use ashpd::{AppID, register_host_app};
    use pipewire as pw;
    use pw::spa;
    use spa::param::ParamType;
    use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
    use spa::param::video::{VideoFormat, VideoInfoRaw};
    use spa::pod::{Object, Pod, Property, PropertyFlags, Value};
    use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Rectangle, SpaTypes};
    use std::cell::RefCell;
    use std::os::fd::OwnedFd;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    const APP_ID: &str = "io.github.tabrizgulmammadov.devicemesh.desktop";
    /// The portal calls together may take this long (a person answers the dialog in this time).
    const PORTAL_WAIT: Duration = Duration::from_secs(120);

    type Result<T> = std::result::Result<T, String>;

    struct Options {
        frames: u32,
        fps: u32,
        timeout: Duration,
        token_file: Option<String>,
        remote_desktop: bool,
    }

    fn options() -> Result<Options> {
        let mut o = Options {
            frames: 60,
            fps: 15,
            timeout: Duration::from_secs(30),
            token_file: None,
            remote_desktop: false,
        };
        let mut args = std::env::args().skip(1);
        while let Some(a) = args.next() {
            let mut value = || args.next().ok_or(format!("{a} needs a value"));
            match a.as_str() {
                "--frames" => o.frames = value()?.parse().map_err(|e| format!("--frames: {e}"))?,
                "--fps" => o.fps = value()?.parse().map_err(|e| format!("--fps: {e}"))?,
                "--timeout" => {
                    let s: u64 = value()?.parse().map_err(|e| format!("--timeout: {e}"))?;
                    o.timeout = Duration::from_secs(s);
                }
                "--token-file" => o.token_file = Some(value()?),
                "--remote-desktop" => o.remote_desktop = true,
                _ => return Err(format!("unknown option {a}")),
            }
        }
        if o.frames == 0 || o.fps == 0 {
            return Err("--frames and --fps must be at least 1".into());
        }
        Ok(o)
    }

    /// What the portal granted.
    struct Granted {
        streams: Vec<Stream>,
        fd: OwnedFd,
    }

    pub fn run() -> Result<()> {
        let o = options()?;
        // A portal call that hangs (for example on a dialog nobody answers) ends the run.
        let done = Arc::new(AtomicBool::new(false));
        let watchdog = done.clone();
        std::thread::spawn(move || {
            std::thread::sleep(PORTAL_WAIT);
            if !watchdog.load(Ordering::SeqCst) {
                println!("error: no portal answer in {} s", PORTAL_WAIT.as_secs());
                std::process::exit(1);
            }
        });
        // zbus's own executor thread keeps the D-Bus connection (and so the portal session)
        // alive while the PipeWire loop runs on the main thread, which `pipewire` requires.
        let (granted, held) = ashpd::zbus::block_on(portal(&o))?;
        done.store(true, Ordering::SeqCst);
        let result = match granted.streams.first() {
            Some(s) => match granted.fd.try_clone() {
                Ok(fd) => frames(&o, s.pipe_wire_node_id(), fd),
                Err(e) => Err(format!("fd: {e}")),
            },
            None => Err("the portal granted no stream".into()),
        };
        ashpd::zbus::block_on(held.close());
        result
    }

    async fn wait<T, E: std::fmt::Display>(
        what: &str,
        f: impl Future<Output = std::result::Result<T, E>>,
    ) -> Result<T> {
        f.await.map_err(|e| format!("{what}: {e}"))
    }

    /// The portal session, kept open while the frames are read and closed after.
    enum Held {
        Cast(Session<Screencast>),
        Remote(Session<RemoteDesktop>),
    }

    impl Held {
        async fn close(self) {
            let r = match self {
                Held::Cast(s) => s.close().await,
                Held::Remote(s) => s.close().await,
            };
            if let Err(e) = r {
                println!("session_close: error: {e}");
            }
        }
    }

    async fn portal(o: &Options) -> Result<(Granted, Held)> {
        let app_id = AppID::try_from(APP_ID).map_err(|e| format!("app id: {e}"))?;
        match register_host_app(app_id).await {
            Ok(()) => println!("registry: registered {APP_ID}"),
            Err(e) => println!("registry: error: {e}"),
        }

        let sc = wait("ScreenCast", Screencast::new()).await?;
        println!("screencast_version: {}", sc.version());
        let sources = sc.available_source_types().await.unwrap_or_default();
        let cursors = sc.available_cursor_modes().await.unwrap_or_default();
        println!("screencast_source_types: {sources:?}");
        println!("screencast_cursor_modes: {cursors:?}");
        let cursor = if cursors.contains(CursorMode::EMBEDDED) {
            CursorMode::EMBEDDED
        } else {
            CursorMode::HIDDEN
        };
        println!("cursor_mode: {cursor:?}");

        let token = o
            .token_file
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty());
        println!("restore_token_passed: {}", token.is_some());

        let sources = SelectSourcesOptions::default()
            .set_sources(SourceType::MONITOR)
            .set_multiple(true)
            .set_cursor_mode(cursor);

        let started = Instant::now();
        let (granted, held, new_token) = if o.remote_desktop {
            let rd = wait("RemoteDesktop", RemoteDesktop::new()).await?;
            println!("remote_desktop_version: {}", rd.version());
            match rd.available_device_types().await {
                Ok(d) => println!("remote_desktop_device_types: {d:?}"),
                Err(e) => println!("remote_desktop_device_types: error: {e}"),
            }
            let session = wait(
                "RemoteDesktop.CreateSession",
                rd.create_session(Default::default()),
            )
            .await?;
            let devices = SelectDevicesOptions::default()
                .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
                .set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(token.as_deref());
            wait(
                "RemoteDesktop.SelectDevices",
                rd.select_devices(&session, devices),
            )
            .await?
            .response()
            .map_err(|e| format!("RemoteDesktop.SelectDevices: {e}"))?;
            select(&sc, &session, sources).await?;
            let response = wait(
                "RemoteDesktop.Start",
                rd.start(&session, None, Default::default()),
            )
            .await?
            .response()
            .map_err(|e| format!("RemoteDesktop.Start: {e}"))?;
            println!("remote_desktop_devices: {:?}", response.devices());
            let fd = wait(
                "ScreenCast.OpenPipeWireRemote",
                sc.open_pipe_wire_remote(&session, Default::default()),
            )
            .await?;
            let streams = response.streams().to_vec();
            if let Some(s) = streams.first() {
                let (w, h) = s.size().unwrap_or((0, 0));
                let (x, y) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
                match rd
                    .notify_pointer_motion_absolute(
                        &session,
                        s.pipe_wire_node_id(),
                        x,
                        y,
                        Default::default(),
                    )
                    .await
                {
                    Ok(()) => println!("notify_pointer_motion_absolute: ok ({x}, {y})"),
                    Err(e) => println!("notify_pointer_motion_absolute: error: {e}"),
                }
            }
            let token = response.restore_token().map(str::to_owned);
            (Granted { streams, fd }, Held::Remote(session), token)
        } else {
            let session = wait(
                "ScreenCast.CreateSession",
                sc.create_session(Default::default()),
            )
            .await?;
            let sources = sources
                .set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(token.as_deref());
            select(&sc, &session, sources).await?;
            let response = wait(
                "ScreenCast.Start",
                sc.start(&session, None, Default::default()),
            )
            .await?
            .response()
            .map_err(|e| format!("ScreenCast.Start: {e}"))?;
            let fd = wait(
                "ScreenCast.OpenPipeWireRemote",
                sc.open_pipe_wire_remote(&session, Default::default()),
            )
            .await?;
            let token = response.restore_token().map(str::to_owned);
            (
                Granted {
                    streams: response.streams().to_vec(),
                    fd,
                },
                Held::Cast(session),
                token,
            )
        };
        println!("start_ms: {}", started.elapsed().as_millis());
        println!("streams: {}", granted.streams.len());
        for s in &granted.streams {
            println!(
                "stream: node {} size {:?} position {:?} source {:?}",
                s.pipe_wire_node_id(),
                s.size(),
                s.position(),
                s.source_type()
            );
        }
        println!("restore_token_returned: {}", new_token.is_some());
        if let (Some(path), Some(t)) = (o.token_file.as_deref(), new_token.as_deref()) {
            std::fs::write(path, t).map_err(|e| format!("write {path}: {e}"))?;
        }
        Ok((granted, held))
    }

    async fn select(
        sc: &Screencast,
        session: &Session<impl IsScreencastSession>,
        sources: SelectSourcesOptions,
    ) -> Result<()> {
        wait(
            "ScreenCast.SelectSources",
            sc.select_sources(session, sources),
        )
        .await?
        .response()
        .map_err(|e| format!("ScreenCast.SelectSources: {e}"))
    }

    /// CPU time of this process (all threads) in nanoseconds, from `/proc/self/task/*/schedstat`.
    fn cpu_ns() -> Option<u64> {
        let mut total = 0u64;
        for t in std::fs::read_dir("/proc/self/task").ok()? {
            let path = t.ok()?.path().join("schedstat");
            let s = std::fs::read_to_string(path).ok()?;
            total += s.split_whitespace().next()?.parse::<u64>().ok()?;
        }
        Some(total)
    }

    #[derive(Default)]
    struct Stats {
        format: Option<VideoInfoRaw>,
        data_type: Option<String>,
        stride: i32,
        frames: u32,
        changed: u32,
        empty: u32,
        first: Option<Instant>,
        last: Option<Instant>,
        cpu_first: Option<u64>,
        cpu_last: Option<u64>,
        work: Duration,
        prev: Vec<u8>,
        error: Option<String>,
    }

    fn pod(obj: Object) -> Result<Vec<u8>> {
        spa::pod::serialize::PodSerializer::serialize(
            std::io::Cursor::new(Vec::new()),
            &Value::Object(obj),
        )
        .map(|(c, _)| c.into_inner())
        .map_err(|e| format!("pod: {e:?}"))
    }

    /// EnumFormat: raw video in one of `formats` (BGRx first; a GL renderer may give only RGBx), any size, at most `fps` frames
    /// a second. No modifier is offered, so the producer has no reason to pick DMA-BUF.
    fn format_pod(fps: u32, formats: &[VideoFormat]) -> Result<Vec<u8>> {
        pod(spa::pod::object!(
            SpaTypes::ObjectParamFormat,
            ParamType::EnumFormat,
            spa::pod::property!(FormatProperties::MediaType, Id, MediaType::Video),
            spa::pod::property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
            Property {
                key: FormatProperties::VideoFormat.as_raw(),
                flags: PropertyFlags::empty(),
                value: Value::Choice(spa::pod::ChoiceValue::Id(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Enum {
                        default: spa::utils::Id(VideoFormat::BGRx.as_raw()),
                        alternatives: formats.iter().map(|f| spa::utils::Id(f.as_raw())).collect(),
                    },
                ))),
            },
            spa::pod::property!(
                FormatProperties::VideoSize,
                Choice,
                Range,
                Rectangle,
                Rectangle {
                    width: 1920,
                    height: 1080
                },
                Rectangle {
                    width: 1,
                    height: 1
                },
                Rectangle {
                    width: 8192,
                    height: 8192
                }
            ),
            spa::pod::property!(
                FormatProperties::VideoFramerate,
                Choice,
                Range,
                Fraction,
                Fraction { num: fps, denom: 1 },
                Fraction { num: 0, denom: 1 },
                Fraction {
                    num: 1000,
                    denom: 1
                }
            ),
            spa::pod::property!(
                FormatProperties::VideoMaxFramerate,
                Choice,
                Range,
                Fraction,
                Fraction { num: fps, denom: 1 },
                Fraction { num: 1, denom: 1 },
                Fraction { num: fps, denom: 1 }
            ),
        ))
    }

    /// Buffers: only shared memory (MemPtr or MemFd), no DMA-BUF.
    fn buffers_pod() -> Result<Vec<u8>> {
        let shm = (1i32 << spa::sys::SPA_DATA_MemPtr) | (1i32 << spa::sys::SPA_DATA_MemFd);
        pod(Object {
            type_: SpaTypes::ObjectParamBuffers.as_raw(),
            id: ParamType::Buffers.as_raw(),
            properties: vec![Property {
                key: spa::sys::SPA_PARAM_BUFFERS_dataType,
                flags: PropertyFlags::empty(),
                value: Value::Choice(spa::pod::ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Flags {
                        default: shm,
                        flags: vec![],
                    },
                ))),
            }],
        })
    }

    /// Reads frames from PipeWire node `node` through the portal's PipeWire remote `fd`.
    fn frames(o: &Options, node: u32, fd: OwnedFd) -> Result<()> {
        pw::init();
        let mainloop =
            pw::main_loop::MainLoopRc::new(None).map_err(|e| format!("pw main loop: {e}"))?;
        let context =
            pw::context::ContextRc::new(&mainloop, None).map_err(|e| format!("pw context: {e}"))?;
        let core = context
            .connect_fd_rc(fd, None)
            .map_err(|e| format!("pw connect: {e}"))?;
        let stream = pw::stream::StreamBox::new(
            &core,
            "devicemesh-wayland-spike",
            pw::properties::properties! {
                *pw::keys::MEDIA_TYPE => "Video",
                *pw::keys::MEDIA_CATEGORY => "Capture",
                *pw::keys::MEDIA_ROLE => "Screen",
            },
        )
        .map_err(|e| format!("pw stream: {e}"))?;

        let stats = Rc::new(RefCell::new(Stats::default()));
        let want = o.frames;
        let buffers = buffers_pod()?;
        let (s1, s2, s3) = (stats.clone(), stats.clone(), stats.clone());
        let (ml1, ml2) = (mainloop.clone(), mainloop.clone());
        let _listener = stream
            .add_local_listener_with_user_data(())
            .state_changed(move |_, _, old, new| {
                println!("pw_state: {old:?} -> {new:?}");
                if let pw::stream::StreamState::Error(e) = new {
                    s1.borrow_mut().error = Some(e);
                    ml1.quit();
                }
            })
            .param_changed(move |stream, _, id, param| {
                let Some(param) = param else { return };
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let mut info = VideoInfoRaw::default();
                if info.parse(param).is_err() {
                    return;
                }
                println!(
                    "format: {:?} {}x{} framerate {}/{} max {}/{} modifier {:#x}",
                    info.format(),
                    info.size().width,
                    info.size().height,
                    info.framerate().num,
                    info.framerate().denom,
                    info.max_framerate().num,
                    info.max_framerate().denom,
                    info.modifier()
                );
                s2.borrow_mut().format = Some(info);
                if let Some(p) = Pod::from_bytes(&buffers)
                    && let Err(e) = stream.update_params(&mut [p])
                {
                    println!("buffers_param: error: {e}");
                }
            })
            .process(move |stream, _| {
                let t0 = Instant::now();
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                let mut st = s3.borrow_mut();
                let Some(d) = buffer.datas_mut().first_mut() else {
                    return;
                };
                let ty = d.type_();
                let (off, size, stride) = (
                    d.chunk().offset() as usize,
                    d.chunk().size() as usize,
                    d.chunk().stride(),
                );
                st.data_type.get_or_insert_with(|| format!("{ty:?}"));
                st.stride = stride;
                let Some(bytes) = d.data() else {
                    st.empty += 1;
                    return;
                };
                let Some(frame) = bytes.get(off..off + size).filter(|f| !f.is_empty()) else {
                    st.empty += 1;
                    return;
                };
                // The work the helper does per frame: copy it out and compare with the last one.
                if st.prev.as_slice() != frame {
                    st.changed += 1;
                    st.prev.clear();
                    st.prev.extend_from_slice(frame);
                }
                let now = Instant::now();
                if st.first.is_none() {
                    st.first = Some(now);
                    st.cpu_first = cpu_ns();
                }
                st.last = Some(now);
                st.frames += 1;
                st.work += t0.elapsed();
                if st.frames >= want {
                    st.cpu_last = cpu_ns();
                    ml2.quit();
                }
            })
            .register()
            .map_err(|e| format!("pw listener: {e}"))?;

        let format = format_pod(
            o.fps,
            &[VideoFormat::BGRx, VideoFormat::BGRA, VideoFormat::RGBx, VideoFormat::RGBA],
        )?;
        let format = Pod::from_bytes(&format).ok_or("format pod")?;
        stream
            .connect(
                spa::utils::Direction::Input,
                Some(node),
                pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
                &mut [format],
            )
            .map_err(|e| format!("pw stream connect: {e}"))?;

        let ml3 = mainloop.clone();
        let timer = mainloop.loop_().add_timer(move |_| ml3.quit());
        let _ = timer.update_timer(Some(o.timeout), None);
        let wall = Instant::now();
        mainloop.run();
        let wall = wall.elapsed();

        let st = stats.borrow();
        if st.cpu_last.is_none() {
            println!("timeout: after {} s", wall.as_secs());
        }
        println!("data_type: {}", st.data_type.as_deref().unwrap_or("none"));
        println!("stride: {}", st.stride);
        println!(
            "frames: {} (changed {}, empty {})",
            st.frames, st.changed, st.empty
        );
        if let (Some(a), Some(b)) = (st.first, st.last) {
            let secs = b.duration_since(a).as_secs_f64();
            if st.frames > 1 && secs > 0.0 {
                println!(
                    "fps: {:.1} over {:.2} s",
                    f64::from(st.frames - 1) / secs,
                    secs
                );
            }
        }
        if st.frames > 0 {
            println!(
                "work_ms_per_frame: {:.2}",
                st.work.as_secs_f64() * 1000.0 / f64::from(st.frames)
            );
        }
        let cpu_end = st.cpu_last.or_else(cpu_ns);
        if let (Some(a), Some(b)) = (st.cpu_first, cpu_end)
            && st.frames > 1
        {
            let ms = b.saturating_sub(a) as f64 / 1e6;
            println!(
                "cpu_ms_per_frame: {:.2} (process, all threads)",
                ms / f64::from(st.frames - 1)
            );
        }
        if let Some(e) = &st.error {
            return Err(format!("pipewire stream: {e}"));
        }
        if st.frames == 0 {
            return Err("no frame arrived".into());
        }
        Ok(())
    }
}
