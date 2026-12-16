//! Video playback through libmpv.
//!
//! mpv renders each frame into an OpenGL texture that egui then draws like any
//! other image, so zoom, pan, drag-out, the context menu and every other
//! control keep working exactly as they do for pictures.
//!
//! Everything here is behind the optional `video` cargo feature. Without it
//! this file compiles to a stub, Yuva never touches libmpv, and it neither
//! needs the DLL nor the import library at build or run time.

use std::{ffi::CStr, ffi::c_void, path::Path, sync::Arc};

/// Extensions treated as video (animated GIF/WebP/APNG stay on the image path).
const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "mov", "avi", "m4v", "wmv", "flv", "ts", "mts", "m2ts", "mpg", "mpeg",
    "ogv", "3gp",
];

pub type GlProc = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

/// What happened inside the player since the last `tick`.
#[derive(Default)]
pub struct VideoEvents {
    /// The file finished opening and playback is starting.
    pub loaded: bool,
    /// Opening or decoding failed.
    pub failed: Option<String>,
    /// The first picture of a newly opened video has been drawn.
    pub first_frame: bool,
}

/// Sound files. With Settings > "Include audio files" they are listed and play
/// like videos; started from outside (Yile, Explorer) they open Music mode.
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "wav", "ogg", "oga", "opus", "m4a", "aac", "wma", "aiff", "aif", "ape", "wv",
    "mka",
];

fn has_extension(path: &Path, list: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| list.iter().any(|known| known.eq_ignore_ascii_case(extension)))
}

/// True for sound files (whatever the settings say).
pub fn is_audio_path(path: &Path) -> bool {
    has_extension(path, AUDIO_EXTENSIONS)
}

/// True for files the viewer plays through mpv (videos, and sound files while
/// "Include audio files" is on), and only in builds that can play them.
pub fn is_video_path(path: &Path) -> bool {
    ENABLED && (has_extension(path, VIDEO_EXTENSIONS) || (include_audio() && is_audio_path(path)))
}

/// Settings > Video > Include audio files. A global so the background folder
/// scans use it too.
static INCLUDE_AUDIO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_include_audio(on: bool) {
    INCLUDE_AUDIO.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn include_audio() -> bool {
    INCLUDE_AUDIO.load(std::sync::atomic::Ordering::Relaxed)
}

/// Settings > Video > Show videos. A global so the background folder scans
/// use it too.
static SHOW_VIDEOS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_show_videos(on: bool) {
    SHOW_VIDEOS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn show_videos() -> bool {
    SHOW_VIDEOS.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(feature = "video")]
pub use real::*;

#[cfg(not(feature = "video"))]
pub use stub::*;

// ---------------------------------------------------------------------------
// Real implementation
// ---------------------------------------------------------------------------

#[cfg(feature = "video")]
mod real {
    use super::{GlProc, VideoEvents};
    use eframe::egui;
    use eframe::glow::{self, HasContext};
    use libmpv2::{
        Mpv,
        render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType},
    };
    use std::{
        cell::{Cell, RefCell},
        ffi::CString,
        ffi::c_void,
        path::{Path, PathBuf},
        sync::{Arc, mpsc},
        time::{Duration, Instant},
    };

    pub const ENABLED: bool = true;

    /// Videos larger than this (on the longest side) are scaled down when
    /// drawn, so an 8K clip does not need a 130 MB texture.
    const MAX_TEXTURE_SIDE: i32 = 3840;

    /// If videos ever show upside down, flip this.
    const FLIP_Y: bool = false;

    struct Target {
        texture: glow::Texture,
        fbo: glow::Framebuffer,
        id: egui::TextureId,
        /// Size of the storage mpv draws into: as large as the picture is shown.
        width: i32,
        height: i32,
        /// Size the picture has as far as the layout is concerned (the video's
        /// own size, capped at `MAX_TEXTURE_SIDE`), whatever the storage is.
        full_width: i32,
        full_height: i32,
    }

    /// A command for the helper thread that talks to one mpv instance.
    type Job = Box<dyn FnOnce(&Mpv) + Send>;

    /// Last known values of the properties Yuva needs on every frame.
    ///
    /// Asking mpv for a property makes the caller wait until mpv's own thread
    /// has time to answer, and that thread can be busy for a couple of hundred
    /// milliseconds after a seek. Done from the UI thread, that froze the whole
    /// window each time a video looped. So mpv tells us about changes instead
    /// (see the `observe_property` calls) and the UI reads these copies.
    struct Seen {
        paused: Cell<bool>,
        eof: Cell<bool>,
        muted: Cell<bool>,
        volume: Cell<f64>,
        time_pos: Cell<Option<f64>>,
        duration: Cell<Option<f64>>,
        dwidth: Cell<i64>,
        dheight: Cell<i64>,
    }

    impl Seen {
        fn new() -> Self {
            Self {
                paused: Cell::new(false),
                eof: Cell::new(false),
                muted: Cell::new(false),
                volume: Cell::new(100.0),
                time_pos: Cell::new(None),
                duration: Cell::new(None),
                dwidth: Cell::new(0),
                dheight: Cell::new(0),
            }
        }

        fn update(&self, name: &str, change: libmpv2::events::PropertyData<'_>) {
            use libmpv2::events::PropertyData::{Double, Flag, Int64};

            match (name, change) {
                ("pause", Flag(value)) => self.paused.set(value),
                ("eof-reached", Flag(value)) => self.eof.set(value),
                ("mute", Flag(value)) => self.muted.set(value),
                ("volume", Double(value)) => self.volume.set(value),
                ("time-pos", Double(value)) => self.time_pos.set(Some(value)),
                ("duration", Double(value)) => self.duration.set(Some(value)),
                ("dwidth", Int64(value)) => self.dwidth.set(value),
                ("dheight", Int64(value)) => self.dheight.set(value),
                _ => {}
            }
        }
    }

    /// One mpv instance. The public `VideoPlayer` below drives two of them.
    struct Player {
        mpv: &'static Mpv,
        client: Mpv,
        seen: Seen,
        /// How many physical pixels wide the picture is drawn right now (0 =
        /// unknown). mpv renders no larger than that, which saves GPU and memory.
        render_hint: Cell<f32>,
        /// Runs pause / seek / volume changes off the UI thread.
        worker: mpsc::Sender<Job>,
        render: RenderContext<'static>,
        gl: Arc<glow::Context>,
        target: Option<Target>,
        pending_start: Option<f64>,
        loading: bool,
        /// A file was opened and its first picture has not been drawn yet.
        awaiting_first_frame: bool,
        file_ready: bool,
        /// For the log: when the last seek (or loop restart) began.
        seek_started: Option<Instant>,
        /// mpv finished a (re)start, and our texture was refreshed afterwards.
        restart_seen: bool,
        fresh_frame: bool,
        volume: f64,
        muted: bool,
        render_error_logged: bool,
    }

    fn get_proc_address(context: &GlProc, name: &str) -> *mut c_void {
        match CString::new(name) {
            Ok(name) => context(&name) as *mut c_void,
            Err(_) => std::ptr::null_mut(),
        }
    }

    impl Player {
        /// Hand a job to the helper thread; it runs in order, off the UI thread.
        fn run(&self, job: impl FnOnce(&Mpv) + Send + 'static) {
            let _ = self.worker.send(Box::new(job));
        }

        /// Wait (briefly) until everything handed to the helper thread is done,
        /// so a new file is never loaded under a pending pause or seek.
        fn sync_worker(&self) {
            let (done, wait) = mpsc::channel();

            self.run(move |_| {
                let _ = done.send(());
            });

            let _ = wait.recv_timeout(Duration::from_millis(1000));
        }

        pub fn new(
            gl: Arc<glow::Context>,
            proc_address: GlProc,
            ctx: egui::Context,
        ) -> Result<Self, String> {
            let mpv = Mpv::with_initializer(|init| {
                init.set_property("vo", "libmpv")?;

                // Best effort: an option this mpv build doesn't know about
                // must not stop video from working.
                let optional: &[(&str, &str)] = &[
                    // Decode on the GPU, then copy back: works with any GL context.
                    ("hwdec", "auto-copy"),
                    // Stay alive with nothing loaded (needed when we stop for a drag).
                    ("idle", "yes"),
                    ("osc", "no"),
                    ("input-default-bindings", "no"),
                    ("input-vo-keyboard", "no"),
                    ("ytdl", "no"),
                    // Keep already-read data (including the start of the file) in
                    // memory, so a loop restart does not have to go back to disk.
                    ("cache", "yes"),
                    ("demuxer-max-bytes", "64MiB"),
                    ("demuxer-max-back-bytes", "128MiB"),
                ];

                for &(name, value) in optional {
                    let _ = init.set_property(name, value);
                }

                Ok(())
            })
            .map_err(|error| format!("Could not start mpv: {error}"))?;

            // One player lives for the whole program, so leaking it gives the
            // render context the 'static borrow it needs.
            let mpv: &'static Mpv = Box::leak(Box::new(mpv));

            let mut render = mpv
                .create_render_context(vec![
                    RenderParam::ApiType(RenderParamApiType::OpenGl),
                    RenderParam::InitParams(OpenGLInitParams {
                        get_proc_address,
                        ctx: proc_address,
                    }),
                ])
                .map_err(|error| format!("Could not create the mpv render context: {error}"))?;

            let repaint = ctx.clone();
            render.set_update_callback(move || repaint.request_repaint());

            // Pause, seek and volume changes wait for mpv's thread to be free,
            // so they run on a small helper thread instead of the UI thread.
            let (worker, jobs) = mpsc::channel::<Job>();

            std::thread::Builder::new()
                .name("mpv-commands".to_owned())
                .spawn(move || {
                    for job in jobs {
                        job(mpv);
                    }
                })
                .map_err(|error| format!("Could not start the mpv command thread: {error}"))?;

            let mut client = mpv
                .create_client(None)
                .map_err(|error| format!("Could not create the mpv event client: {error}"))?;
            let _ = client.disable_deprecated_events();

            let wake = ctx.clone();
            client.set_wakeup_callback(move || wake.request_repaint());

            // mpv reports changes to these; see `Seen`.
            for (id, name, format) in [
                (1, "pause", libmpv2::Format::Flag),
                (2, "eof-reached", libmpv2::Format::Flag),
                (3, "time-pos", libmpv2::Format::Double),
                (4, "duration", libmpv2::Format::Double),
                (5, "dwidth", libmpv2::Format::Int64),
                (6, "dheight", libmpv2::Format::Int64),
                (7, "volume", libmpv2::Format::Double),
                (8, "mute", libmpv2::Format::Flag),
            ] {
                if let Err(error) = client.observe_property(name, format, id) {
                    tracing::warn!(property = name, error = %error, "Could not observe mpv property");
                }
            }

            tracing::info!("mpv started");

            Ok(Self {
                mpv,
                client,
                seen: Seen::new(),
                render_hint: Cell::new(0.0),
                worker,
                render,
                gl,
                target: None,
                pending_start: None,
                loading: false,
                awaiting_first_frame: false,
                file_ready: false,
                seek_started: None,
                restart_seen: false,
                fresh_frame: false,
                volume: 100.0,
                muted: false,
                render_error_logged: false,
            })
        }

        pub fn load(
            &mut self,
            path: &Path,
            start: Option<f64>,
            paused: bool,
            volume: f64,
            muted: bool,
            looping: bool,
        ) -> Result<(), String> {
            self.sync_worker();
            self.seen.eof.set(false);
            self.seen.time_pos.set(None);
            self.seen.paused.set(paused);
            // Forget the last video's size: until mpv says how big this one is, nothing is drawn, so a tall video
            // isn't squeezed into the previous one's wide frame (black bars at the sides) while it loads.
            self.seen.dwidth.set(0);
            self.seen.dheight.set(0);

            let _ = self.mpv.set_property("pause", paused);
            let _ = self.mpv.set_property("volume", volume);
            let _ = self.mpv.set_property("mute", muted);
            self.set_looping(looping);

            // Sound files: no picture from mpv (the viewer shows the cover itself).
            let _ = self.mpv.set_property("vid", if super::is_audio_path(path) { "no" } else { "auto" });

            self.pending_start = start;
            self.loading = true;
            self.awaiting_first_frame = true;
            self.file_ready = false;
            self.volume = volume;
            self.muted = muted;

            let text = path.to_string_lossy().into_owned();

            tracing::info!(path = %text, volume, muted, looping, "Loading video");

            self.mpv
                .command("loadfile", &[&text, "replace"])
                .map_err(|error| error.to_string())
        }

        /// Unload the file so nothing keeps it open (Windows refuses to move or
        /// delete a file that is still open).
        pub fn stop(&mut self) {
            self.sync_worker();
            let _ = self.mpv.command("stop", &[]);
            self.loading = false;
            self.pending_start = None;
            self.awaiting_first_frame = false;

            // The file is only really released once mpv has gone idle; wait a
            // moment so a delete or move right after this does not hit a lock.
            for _ in 0..100 {
                if self.mpv.get_property::<bool>("idle-active").unwrap_or(true) {
                    break;
                }

                std::thread::sleep(Duration::from_millis(10));
            }
        }

        pub fn tick(&mut self, frame: &mut eframe::Frame) -> VideoEvents {
            let mut events = VideoEvents::default();

            // A property that became unavailable also comes back as `None`, so
            // look at a fixed number of events rather than stopping at the first.
            for _ in 0..64 {
                let Some(event) = self.client.wait_event(0.0) else {
                    continue;
                };

                match event {
                    Ok(libmpv2::events::Event::PropertyChange { name, change, .. }) => {
                        self.seen.update(name, change);
                    }
                    Ok(libmpv2::events::Event::FileLoaded) => {
                        events.loaded = true;
                        self.loading = false;
                        self.file_ready = true;

                        // Only for the log: each of these waits for mpv.
                        if tracing::enabled!(tracing::Level::DEBUG) {
                            if let Ok(decoder) = self.mpv.get_property::<String>("hwdec-current") {
                                tracing::debug!(hwdec = %decoder, "Video decoder in use");
                            }

                            tracing::debug!(
                                audio_buffer = ?self.mpv.get_property::<f64>("audio-buffer").ok(),
                                video_sync = ?self.mpv.get_property::<String>("video-sync").ok(),
                                audio_device = ?self.mpv.get_property::<String>("current-ao").ok(),
                                "mpv playback settings"
                            );
                        }

                        // Make sure the remembered volume really is the one in use.
                        let _ = self.mpv.set_property("volume", self.volume);
                        let _ = self.mpv.set_property("mute", self.muted);

                        if let Some(start) = self.pending_start.take() {
                            let _ = self
                                .mpv
                                .command("seek", &[&format!("{start:.3}"), "absolute"]);
                        }
                    }
                    Ok(libmpv2::events::Event::EndFile(reason)) => {
                        let text = format!("{reason:?}");

                        if self.loading && text.contains("Error") {
                            self.loading = false;
                            events.failed = Some(text);
                        }
                    }
                    Ok(libmpv2::events::Event::Seek) => {
                        self.seek_started = Some(Instant::now());
                    }
                    Ok(libmpv2::events::Event::PlaybackRestart) => {
                        self.restart_seen = true;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if self.loading {
                            self.loading = false;
                            events.failed = Some(error.to_string());
                        } else {
                            tracing::warn!(error = %error, "mpv reported an error");
                        }
                    }
                }
            }

            // Bit 0 of the update flags means "a new frame is ready".
            let flags = self.render.update().unwrap_or(0);

            // After a (re)start, draw the current picture even if no "new frame"
            // flag arrived, so a paused standby player always holds frame 0.
            let needs_render = flags & 1 != 0
                || (self.restart_seen && !self.fresh_frame)
                || self.target_needs_resize();

            if needs_render && self.render_frame(frame) {
                if self.restart_seen {
                    self.fresh_frame = true;
                }

                if let Some(started) = self.seek_started.take() {
                    // How long a seek or loop restart took to show a picture.
                    tracing::debug!(
                        milliseconds = started.elapsed().as_millis() as u64,
                        "First picture after seek or loop restart"
                    );
                }

                if self.awaiting_first_frame && self.file_ready {
                    self.awaiting_first_frame = false;
                    events.first_frame = true;
                }
            }

            events
        }

        fn display_size(&self) -> Option<(i32, i32)> {
            // The size didn't change from the last file, so mpv sent no change for it: ask.
            if self.seen.dwidth.get() <= 0 && self.file_ready {
                if let (Ok(w), Ok(h)) = (self.mpv.get_property::<i64>("dwidth"), self.mpv.get_property::<i64>("dheight")) {
                    self.seen.dwidth.set(w);
                    self.seen.dheight.set(h);
                }
            }
            let width = self.seen.dwidth.get();
            let height = self.seen.dheight.get();

            if width > 0 && height > 0 {
                Some((width as i32, height as i32))
            } else {
                None
            }
        }

        /// (storage width, storage height, full width, full height) for a video
        /// of the given size. The storage follows how big the picture is drawn,
        /// in steps of an eighth so it is not reallocated all the time.
        fn target_dims(&self, native_width: i32, native_height: i32) -> (i32, i32, i32, i32) {
            let scale = (MAX_TEXTURE_SIDE as f64 / native_width.max(native_height) as f64).min(1.0);
            let full_width = ((native_width as f64 * scale).round() as i32).max(1);
            let full_height = ((native_height as f64 * scale).round() as i32).max(1);

            let hint = self.render_hint.get() as f64;

            let step = if hint > 0.0 {
                ((hint / full_width as f64 * 8.0).ceil() / 8.0).clamp(0.125, 1.0)
            } else {
                1.0
            };

            let width = ((full_width as f64 * step).round() as i32).max(1);
            let height = ((full_height as f64 * step).round() as i32).max(1);

            (width, height, full_width, full_height)
        }

        /// True when the picture is now shown at a size the storage no longer fits.
        fn target_needs_resize(&self) -> bool {
            let (Some(target), Some((native_width, native_height))) =
                (&self.target, self.display_size())
            else {
                return false;
            };

            let (width, height, _, _) = self.target_dims(native_width, native_height);

            target.width != width || target.height != height
        }

        fn ensure_target(&mut self, frame: &mut eframe::Frame, native_width: i32, native_height: i32) -> bool {
            let (width, height, full_width, full_height) =
                self.target_dims(native_width, native_height);

            if let Some(target) = &mut self.target {
                if target.width == width && target.height == height {
                    return true;
                }

                // Same texture object, new storage: egui's registration of it
                // stays valid and nothing leaks.
                unsafe {
                    self.gl.bind_texture(glow::TEXTURE_2D, Some(target.texture));
                    self.gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        glow::RGBA8 as i32,
                        width,
                        height,
                        0,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(None),
                    );
                    self.gl.bind_texture(glow::TEXTURE_2D, None);
                }

                target.width = width;
                target.height = height;
                target.full_width = full_width;
                target.full_height = full_height;
                return true;
            }

            let created = unsafe {
                let gl = &self.gl;

                let texture = match gl.create_texture() {
                    Ok(texture) => texture,
                    Err(error) => {
                        tracing::error!(error = %error, "Could not create video texture");
                        return false;
                    }
                };

                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MIN_FILTER,
                    glow::LINEAR as i32,
                );
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MAG_FILTER,
                    glow::LINEAR as i32,
                );
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_WRAP_S,
                    glow::CLAMP_TO_EDGE as i32,
                );
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_WRAP_T,
                    glow::CLAMP_TO_EDGE as i32,
                );
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    width,
                    height,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );

                let fbo = match gl.create_framebuffer() {
                    Ok(fbo) => fbo,
                    Err(error) => {
                        tracing::error!(error = %error, "Could not create video framebuffer");
                        gl.bind_texture(glow::TEXTURE_2D, None);
                        gl.delete_texture(texture);
                        return false;
                    }
                };

                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                );

                let complete =
                    gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;

                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                gl.bind_texture(glow::TEXTURE_2D, None);

                if !complete {
                    tracing::error!("Video framebuffer is incomplete");
                    gl.delete_framebuffer(fbo);
                    gl.delete_texture(texture);
                    return false;
                }

                (texture, fbo)
            };

            let id = frame.register_native_glow_texture(created.0);

            self.target = Some(Target {
                texture: created.0,
                fbo: created.1,
                id,
                width,
                height,
                full_width,
                full_height,
            });

            true
        }

        /// Returns true when a picture was drawn into the texture.
        fn render_frame(&mut self, frame: &mut eframe::Frame) -> bool {
            let Some((width, height)) = self.display_size() else {
                return false;
            };

            if !self.ensure_target(frame, width, height) {
                return false;
            }

            let Some(target) = &self.target else {
                return false;
            };

            let fbo = target.fbo;
            let (target_width, target_height) = (target.width, target.height);

            unsafe {
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            }

            let result =
                self.render
                    .render::<()>(fbo.0.get() as i32, target_width, target_height, FLIP_Y);

            // mpv leaves GL in an arbitrary state; put back what egui expects.
            unsafe {
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                self.gl.use_program(None);
                self.gl.bind_vertex_array(None);
                self.gl.active_texture(glow::TEXTURE0);
                self.gl.bind_texture(glow::TEXTURE_2D, None);
                self.gl.disable(glow::SCISSOR_TEST);
                self.gl.disable(glow::DEPTH_TEST);
            }

            match result {
                Ok(_) => true,
                Err(error) => {
                    if !self.render_error_logged {
                        self.render_error_logged = true;
                        tracing::error!(error = %error, "mpv could not render a frame");
                    }

                    false
                }
            }
        }

        pub fn eof_reached(&self) -> bool {
            self.seen.eof.get()
        }

        /// True once a restart finished and its first picture is in our texture.
        pub fn restart_ready(&self) -> bool {
            self.restart_seen && self.fresh_frame
        }

        /// Go back to the start and show frame 0, paused, ready to take over.
        pub fn begin_rearm(&mut self) {
            self.restart_seen = false;
            self.fresh_frame = false;
            self.seen.eof.set(false);
            self.seen.time_pos.set(Some(0.0));
            self.seek_to(0.0);
        }

        pub fn texture(&self) -> Option<(egui::TextureId, egui::Vec2)> {
            // The layout sees the full size; the storage behind it may be smaller.
            self.target.as_ref().map(|target| {
                (
                    target.id,
                    egui::vec2(target.full_width as f32, target.full_height as f32),
                )
            })
        }

        pub fn video_size(&self) -> Option<(u32, u32)> {
            self.display_size()
                .map(|(width, height)| (width as u32, height as u32))
        }

        pub fn position(&self) -> Option<f64> {
            self.seen.time_pos.get()
        }

        pub fn duration(&self) -> Option<f64> {
            self.seen.duration.get()
        }

        pub fn paused(&self) -> bool {
            self.seen.paused.get()
        }

        pub fn muted(&self) -> bool {
            self.seen.muted.get()
        }

        pub fn volume(&self) -> f64 {
            self.seen.volume.get()
        }

        pub fn set_paused(&self, paused: bool) {
            self.seen.paused.set(paused);
            self.run(move |mpv| {
                let _ = mpv.set_property("pause", paused);
            });
        }

        pub fn toggle_pause(&self) {
            self.set_paused(!self.paused());
        }

        pub fn set_muted(&self, muted: bool) {
            self.seen.muted.set(muted);
            self.run(move |mpv| {
                let _ = mpv.set_property("mute", muted);
            });
        }

        #[allow(dead_code)]
        pub fn toggle_mute(&self) {
            self.set_muted(!self.muted());
        }

        pub fn set_volume(&self, volume: f64) {
            let volume = volume.clamp(0.0, 100.0);

            self.seen.volume.set(volume);
            self.run(move |mpv| {
                let _ = mpv.set_property("volume", volume);
            });
        }

        pub fn set_looping(&self, looping: bool) {
            let _ = self
                .mpv
                .set_property("loop-file", if looping { "inf" } else { "no" });

            // Holding the last frame at the end only matters without a loop;
            // keeping it off while looping keeps the restart as direct as possible.
            let _ = self
                .mpv
                .set_property("keep-open", if looping { "no" } else { "yes" });
        }

        /// Apply user-supplied mpv options such as `audio-buffer=0.05`, so loop
        /// and playback behaviour can be experimented with without a rebuild.
        pub fn apply_options(&self, text: &str) {
            for token in text.split_whitespace() {
                let token = token.trim_start_matches('-');

                let (name, value) = match token.split_once('=') {
                    Some((name, value)) => (name, value),
                    None => (token, "yes"),
                };

                if name.is_empty() {
                    continue;
                }

                match self.mpv.set_property(name, value) {
                    Ok(()) => tracing::debug!(name, value, "Applied extra mpv option"),
                    Err(error) => {
                        tracing::warn!(name, value, error = %error, "Could not apply mpv option")
                    }
                }
            }
        }

        /// GPU decoding (copied back to memory) or plain software decoding.
        pub fn set_hardware_decoding(&self, enabled: bool) {
            let _ = self
                .mpv
                .set_property("hwdec", if enabled { "auto-copy" } else { "no" });
        }

        pub fn seek_to(&self, seconds: f64) {
            self.run(move |mpv| {
                let _ = mpv.command("seek", &[&format!("{seconds:.3}"), "absolute"]);
            });
        }

        pub fn seek_by(&self, seconds: f64) {
            self.run(move |mpv| {
                let _ = mpv.command("seek", &[&format!("{seconds:.3}"), "relative"]);
            });
        }

        /// One-line summary for the Properties window.
        pub fn describe(&self) -> Option<String> {
            let mut parts = Vec::new();

            if let Some(duration) = self.duration() {
                let total = duration.round() as u64;
                parts.push(format!(
                    "{}:{:02}:{:02}",
                    total / 3600,
                    (total / 60) % 60,
                    total % 60
                ));
            }

            if let Some(fps) = self.mpv.get_property::<f64>("container-fps").ok() {
                parts.push(format!("{fps:.2} fps"));
            }

            if let Ok(codec) = self.mpv.get_property::<String>("video-format") {
                parts.push(format!("video {codec}"));
            }

            if let Ok(codec) = self.mpv.get_property::<String>("audio-codec-name") {
                parts.push(format!("audio {codec}"));
            }

            if parts.is_empty() {
                None
            } else {
                Some(parts.join(", "))
            }
        }
    }

    // -----------------------------------------------------------------------
    // Two players: gapless looping
    // -----------------------------------------------------------------------

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Standby {
        /// Nothing is being prepared.
        Off,
        /// The standby player is opening the file (or going back to the start).
        Loading,
        /// The standby player shows frame 0, paused, and can take over at once.
        Ready,
        /// Preparing failed; looping falls back to a plain seek until the next video.
        Failed,
    }

    /// Plays a video, and while looping keeps a second player waiting on frame 0.
    /// When the first reaches the end the second is simply un-paused, so the
    /// restart does not have to wait for a seek, a decoder restart or the audio
    /// buffer. The first player then rewinds in the background.
    pub struct VideoPlayer {
        players: [Player; 2],
        active: usize,
        ctx: egui::Context,
        looping: Cell<bool>,
        standby: Standby,
        rearming: bool,
        active_loaded: bool,
        path: Option<PathBuf>,
        volume: Cell<f64>,
        muted: Cell<bool>,
        hwdec: Cell<bool>,
        extra_options: RefCell<String>,
        last_fallback: Option<Instant>,
        /// For the log: when the current loop pass began.
        loop_started: Option<Instant>,
    }

    impl VideoPlayer {
        pub fn new(
            gl: Arc<glow::Context>,
            proc_address: GlProc,
            ctx: egui::Context,
        ) -> Result<Self, String> {
            let first = Player::new(Arc::clone(&gl), proc_address.clone(), ctx.clone())?;
            let second = Player::new(gl, proc_address, ctx.clone())?;

            tracing::info!("Second mpv player ready for gapless looping");

            Ok(Self {
                players: [first, second],
                active: 0,
                ctx,
                looping: Cell::new(true),
                standby: Standby::Off,
                rearming: false,
                active_loaded: false,
                path: None,
                volume: Cell::new(100.0),
                muted: Cell::new(false),
                hwdec: Cell::new(true),
                extra_options: RefCell::new(String::new()),
                last_fallback: None,
                loop_started: None,
            })
        }

        pub fn load(
            &mut self,
            path: &Path,
            start: Option<f64>,
            paused: bool,
            volume: f64,
            muted: bool,
            looping: bool,
        ) -> Result<(), String> {
            self.looping.set(looping);
            self.volume.set(volume);
            self.muted.set(muted);
            self.path = Some(path.to_path_buf());
            self.active_loaded = false;
            self.rearming = false;
            self.standby = Standby::Off;

            // Whatever the standby player was holding belongs to the old video.
            let standby = 1 - self.active;
            self.players[standby].stop();

            // The players never loop by themselves: they stop on the last frame
            // and this type decides what happens next.
            self.players[self.active].load(path, start, paused, volume, muted, false)
        }

        pub fn stop(&mut self) {
            for player in &mut self.players {
                player.stop();
            }

            self.standby = Standby::Off;
            self.rearming = false;
            self.active_loaded = false;
        }

        pub fn tick(&mut self, frame: &mut eframe::Frame) -> VideoEvents {
            let tick_began = Instant::now();
            let active = self.active;
            let standby_index = 1 - active;

            let mut events = self.players[active].tick(frame);
            let mut standby_events = self.players[standby_index].tick(frame);

            // A sound file has no picture: being open is as far as it gets.
            if self.path.as_deref().is_some_and(super::is_audio_path) {
                events.first_frame |= events.loaded;
                standby_events.first_frame |= standby_events.loaded;
            }

            if events.first_frame {
                self.active_loaded = true;
                self.loop_started = Some(Instant::now());
            }

            // Is the standby player ready to take over?
            if self.standby == Standby::Loading {
                let ready = if self.rearming {
                    self.players[standby_index].restart_ready()
                } else {
                    standby_events.first_frame
                };

                if ready {
                    self.standby = Standby::Ready;
                    tracing::debug!("Loop standby ready");
                } else if let Some(error) = standby_events.failed {
                    tracing::warn!(error = %error, "Loop standby failed");
                    self.standby = Standby::Failed;
                }
            }

            // Start preparing the standby player once the video is on screen.
            if self.looping.get() && self.active_loaded && self.standby == Standby::Off {
                if let Some(path) = self.path.clone() {
                    let hwdec = self.hwdec.get();
                    let extra = self.extra_options.borrow().clone();
                    let volume = self.volume.get();
                    let muted = self.muted.get();

                    let player = &mut self.players[standby_index];
                    player.set_hardware_decoding(hwdec);
                    player.apply_options(&extra);

                    // Paused, so it only ever shows frame 0 and makes no sound.
                    match player.load(&path, None, true, volume, muted, false) {
                        Ok(()) => {
                            self.standby = Standby::Loading;
                            self.rearming = false;
                        }
                        Err(error) => {
                            tracing::warn!(error = %error, "Could not prepare the loop standby");
                            self.standby = Standby::Failed;
                        }
                    }
                }
            }

            // Reached the end of the file?
            if self.looping.get()
                && self.active_loaded
                && self.players[self.active].eof_reached()
            {
                self.restart_loop();
            }

            // Pictures arrive (and redraw the window) by themselves while it
            // plays; after the last one nothing does. So wake up once, just after
            // the end is due, instead of redrawing the window at 60 Hz to look
            // for it (that made dragging the window feel laggy).
            if self.looping.get()
                && self.active_loaded
                && !self.players[self.active].paused()
            {
                let remaining = match (
                    self.players[self.active].duration(),
                    self.players[self.active].position(),
                ) {
                    (Some(duration), Some(position)) => (duration - position).max(0.0),
                    _ => 0.0,
                };

                // A few milliseconds after the end is due; the end-of-file
                // notice from mpv wakes us as well, whichever comes first.
                let wait = Duration::from_secs_f64(remaining.min(0.5)) + Duration::from_millis(3);
                self.ctx.request_repaint_after(wait);
            }

            // Anything slow here freezes the window; leave a note in the log.
            if tick_began.elapsed() > Duration::from_millis(20) {
                tracing::debug!(
                    milliseconds = tick_began.elapsed().as_millis() as u64,
                    "Slow video tick"
                );
            }

            events
        }

        fn restart_loop(&mut self) {
            let old = self.active;
            let new = 1 - old;

            // For the log: how long this pass really took compared with the file.
            if let (Some(started), Some(duration)) =
                (self.loop_started, self.players[old].duration())
            {
                let elapsed_ms = started.elapsed().as_millis() as i64;
                let file_ms = (duration * 1000.0) as i64;

                tracing::debug!(
                    elapsed_ms,
                    file_ms,
                    gap_ms = elapsed_ms - file_ms,
                    "Loop pass"
                );
            }

            self.loop_started = Some(Instant::now());

            if self.standby == Standby::Ready {
                self.players[new].set_paused(false);
                self.active = new;

                self.players[old].set_paused(true);
                self.players[old].begin_rearm();

                self.standby = Standby::Loading;
                self.rearming = true;

                tracing::debug!("Loop: switched to the pre-loaded player");
            } else if self
                .last_fallback
                .is_none_or(|at| at.elapsed() > Duration::from_millis(600))
            {
                // Not ready (a very short clip, or preparing failed): seek back
                // as before, with the usual small gap.
                self.last_fallback = Some(Instant::now());
                self.players[old].seek_to(0.0);
                self.players[old].set_paused(false);

                tracing::debug!("Loop: standby not ready, seeking instead");
            }
        }

        pub fn texture(&self) -> Option<(egui::TextureId, egui::Vec2)> {
            self.players[self.active].texture()
        }

        /// Tell the players how many physical pixels wide the picture is drawn,
        /// so mpv does not render more pixels than are shown.
        pub fn set_render_hint(&self, physical_width: f32) {
            for player in &self.players {
                player.render_hint.set(physical_width);
            }
        }

        pub fn video_size(&self) -> Option<(u32, u32)> {
            self.players[self.active].video_size()
        }

        pub fn position(&self) -> Option<f64> {
            self.players[self.active].position()
        }

        pub fn duration(&self) -> Option<f64> {
            self.players[self.active].duration()
        }

        pub fn paused(&self) -> bool {
            self.players[self.active].paused()
        }

        pub fn muted(&self) -> bool {
            self.players[self.active].muted()
        }

        pub fn volume(&self) -> f64 {
            self.players[self.active].volume()
        }

        #[allow(dead_code)]
        pub fn set_paused(&self, paused: bool) {
            self.players[self.active].set_paused(paused);
        }

        pub fn toggle_pause(&self) {
            self.players[self.active].toggle_pause();
        }

        pub fn set_muted(&self, muted: bool) {
            self.muted.set(muted);

            for player in &self.players {
                player.set_muted(muted);
            }
        }

        pub fn toggle_mute(&self) {
            self.set_muted(!self.players[self.active].muted());
        }

        pub fn set_volume(&self, volume: f64) {
            self.volume.set(volume);

            for player in &self.players {
                player.set_volume(volume);
            }
        }

        pub fn set_looping(&self, looping: bool) {
            self.looping.set(looping);
        }

        pub fn set_hardware_decoding(&self, enabled: bool) {
            self.hwdec.set(enabled);

            for player in &self.players {
                player.set_hardware_decoding(enabled);
            }
        }

        pub fn apply_options(&self, text: &str) {
            *self.extra_options.borrow_mut() = text.to_owned();

            for player in &self.players {
                player.apply_options(text);
            }
        }

        pub fn seek_to(&self, seconds: f64) {
            self.players[self.active].seek_to(seconds);
        }

        pub fn seek_by(&self, seconds: f64) {
            self.players[self.active].seek_by(seconds);
        }

        pub fn describe(&self) -> Option<String> {
            self.players[self.active].describe()
        }
    }
}

// ---------------------------------------------------------------------------
// Stub: builds without the `video` feature
// ---------------------------------------------------------------------------

#[cfg(not(feature = "video"))]
#[allow(dead_code)]
mod stub {
    use super::{GlProc, VideoEvents};
    use eframe::egui;
    use eframe::glow;
    use std::{path::Path, sync::Arc};

    pub const ENABLED: bool = false;

    pub struct VideoPlayer;

    impl VideoPlayer {
        pub fn new(
            _gl: Arc<glow::Context>,
            _proc_address: GlProc,
            _ctx: egui::Context,
        ) -> Result<Self, String> {
            Err("Yuva was built without video support".to_owned())
        }

        pub fn load(
            &mut self,
            _path: &Path,
            _start: Option<f64>,
            _paused: bool,
            _volume: f64,
            _muted: bool,
            _looping: bool,
        ) -> Result<(), String> {
            Err("Yuva was built without video support".to_owned())
        }

        pub fn stop(&mut self) {}

        pub fn tick(&mut self, _frame: &mut eframe::Frame) -> VideoEvents {
            VideoEvents::default()
        }

        pub fn texture(&self) -> Option<(egui::TextureId, egui::Vec2)> {
            None
        }

        pub fn set_render_hint(&self, _physical_width: f32) {}

        pub fn video_size(&self) -> Option<(u32, u32)> {
            None
        }

        pub fn position(&self) -> Option<f64> {
            None
        }

        pub fn duration(&self) -> Option<f64> {
            None
        }

        pub fn paused(&self) -> bool {
            false
        }

        pub fn muted(&self) -> bool {
            false
        }

        pub fn volume(&self) -> f64 {
            100.0
        }

        pub fn set_paused(&self, _paused: bool) {}
        pub fn toggle_pause(&self) {}
        pub fn set_muted(&self, _muted: bool) {}
        pub fn toggle_mute(&self) {}
        pub fn set_volume(&self, _volume: f64) {}
        pub fn set_looping(&self, _looping: bool) {}
        pub fn set_hardware_decoding(&self, _enabled: bool) {}
        pub fn apply_options(&self, _text: &str) {}
        pub fn seek_to(&self, _seconds: f64) {}
        pub fn seek_by(&self, _seconds: f64) {}

        pub fn describe(&self) -> Option<String> {
            None
        }
    }
}
