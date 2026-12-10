//! High-quality downscaling for still images.
//!
//! The GPU's mipmaps are fast but crude: fine lines (power cables, hair, text)
//! break into jaggies or shimmer when a big picture is zoomed out. So once the
//! view has stayed the same for a moment, a worker thread resamples the picture
//! to exactly the size it has on screen with a Lanczos filter, and that copy is
//! shown pixel for pixel. While zooming or resizing, the GPU version is shown,
//! so nothing feels slower.

#[allow(unused_imports)]
use super::*;

use fast_image_resize as fr;

/// How long the view must stay the same before resampling.
const SETTLE: Duration = Duration::from_millis(120);

/// The picture and the size it is shown at, in physical pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct HqKey {
    /// Identity of the decoded frame (its Arc's address).
    source: usize,
    size: [u32; 2],
}

#[derive(Default)]
pub(crate) struct HqScale {
    /// The source frame is kept alive alongside its key, so its address can't
    /// be reused by another picture while the key is around.
    ready: Option<(HqKey, Arc<ColorImage>, TextureHandle)>,
    wanted: Option<(HqKey, Instant)>,
    pending: Option<(HqKey, Arc<ColorImage>, Receiver<Option<ColorImage>>)>,
}

impl HqScale {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

impl Yuva {
    /// The resampled texture to paint instead of the normal one, if it is ready
    /// for exactly this picture and size. `display_size` is in points.
    pub(crate) fn hq_texture(&mut self, ctx: &egui::Context, texture_id: egui::TextureId, display_size: Vec2) -> Option<egui::TextureId> {
        let usable = self.settings.smooth_downscaling
            && self.settings.hq_downscaling
            && !self.video_active
            && self.texture.as_ref().is_some_and(|texture| texture.id() == texture_id);

        let frame = self
            .current
            .as_ref()
            .filter(|current| usable && current.frames.len() == 1)
            .map(|current| Arc::clone(&current.frames[0].image));

        let Some(frame) = frame else {
            if self.hq.ready.is_some() || self.hq.pending.is_some() {
                self.hq.clear();
            }
            return None;
        };

        let ppp = ctx.pixels_per_point();
        let size = [
            (display_size.x * ppp).round().max(1.0) as u32,
            (display_size.y * ppp).round().max(1.0) as u32,
        ];

        // Only for shrinking: at 100 % and above the GPU copy is already exact.
        if size[0] as usize >= frame.size[0] || size[1] as usize >= frame.size[1] {
            self.hq.wanted = None;
            return None;
        }

        let key = HqKey { source: Arc::as_ptr(&frame) as usize, size };

        // A finished job.
        if let Some((job_key, job_source, rx)) = &self.hq.pending {
            match rx.try_recv() {
                Ok(result) => {
                    let (job_key, job_source) = (*job_key, Arc::clone(job_source));
                    self.hq.pending = None;

                    if let Some(image) = result {
                        let options = egui::TextureOptions::LINEAR;
                        match self.hq.ready.as_mut() {
                            Some((ready_key, ready_source, texture)) => {
                                texture.set(image, options);
                                *ready_key = job_key;
                                *ready_source = job_source;
                            }
                            None => {
                                let texture = ctx.load_texture("yuva-hq", image, options);
                                self.hq.ready = Some((job_key, job_source, texture));
                            }
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.hq.pending = None,
            }
        }

        if let Some((ready_key, _, texture)) = &self.hq.ready {
            if *ready_key == key {
                return Some(texture.id());
            }
        }

        // Wait for the view to settle, then resample once.
        let since = match self.hq.wanted {
            Some((wanted, since)) if wanted == key => since,
            _ => {
                let now = Instant::now();
                self.hq.wanted = Some((key, now));
                now
            }
        };

        let already_running = self.hq.pending.as_ref().is_some_and(|(job_key, _, _)| *job_key == key);

        if !already_running {
            let waited = since.elapsed();

            if waited >= SETTLE {
                let (tx, rx) = mpsc::channel();
                let thread_ctx = ctx.clone();
                let pinned = Arc::clone(&frame);

                std::thread::spawn(move || {
                    let started = Instant::now();
                    let result = resample(&frame, size);
                    tracing::debug!(
                        from = ?frame.size,
                        to = ?size,
                        ms = started.elapsed().as_millis() as u64,
                        ok = result.is_some(),
                        "High-quality downscale"
                    );
                    let _ = tx.send(result);
                    thread_ctx.request_repaint();
                });

                self.hq.pending = Some((key, pinned, rx));
            } else {
                ctx.request_repaint_after(SETTLE - waited);
            }
        }

        None
    }
}

/// Lanczos3 resample of a (premultiplied) egui image to `size`.
fn resample(image: &ColorImage, size: [u32; 2]) -> Option<ColorImage> {
    let (width, height) = (image.size[0] as u32, image.size[1] as u32);

    // Color32 is #[repr(C)] [u8; 4] (premultiplied RGBA): view it as bytes.
    // Resampling premultiplied pixels is also what keeps transparent edges clean.
    let bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(image.pixels.as_ptr().cast::<u8>(), image.pixels.len() * 4)
    };
    debug_assert_eq!(std::mem::size_of::<egui::Color32>(), 4);

    let source = fr::images::ImageRef::new(width, height, bytes, fr::PixelType::U8x4).ok()?;
    let mut target = fr::images::Image::new(size[0], size[1], fr::PixelType::U8x4);
    let options = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Lanczos3));

    fr::Resizer::new().resize(&source, &mut target, &options).ok()?;

    let pixels = target
        .buffer()
        .chunks_exact(4)
        .map(|p| {
            // Lanczos can overshoot a little; premultiplied colour can't exceed alpha.
            let a = p[3];
            egui::Color32::from_rgba_premultiplied(p[0].min(a), p[1].min(a), p[2].min(a), a)
        })
        .collect();

    Some(ColorImage::new([size[0] as usize, size[1] as usize], pixels))
}
