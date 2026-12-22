//! The crop box, drawn over the picture: the video in the Editor ("Crop the
//! video") or an image (File operation > Crop, or C).
//!
//! Drag inside the box to move it, drag an edge or corner to resize it, or
//! drag anywhere else on the picture to draw a new one. Shift keeps the shape
//! (a square when drawing a new box). Ctrl+drag pans while zoomed in.
//! The box is kept in picture pixels, so zoom and window size don't matter.

#[allow(unused_imports)]
use super::*;

/// How close (in screen points) the pointer must be to grab an edge.
const GRAB_TOLERANCE: f32 = 8.0;
const HANDLE_SIZE: f32 = 7.0;
/// The smallest box, in picture pixels.
const MIN_SIDE: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Grab {
    Move,
    Resize { left: bool, right: bool, top: bool, bottom: bool },
    /// Drawing a new box from this picture point.
    New { anchor: Vec2 },
    Pan,
}

#[derive(Clone, Copy)]
struct CropDrag {
    grab: Grab,
    /// The box when the drag started: x, y, w, h in picture pixels.
    start: [f32; 4],
    /// Where the drag started, in picture pixels.
    origin: Vec2,
}

pub(crate) struct CropBox {
    /// Picture size in pixels, as shown (after rotation).
    pub(crate) source: [u32; 2],
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) w: u32,
    pub(crate) h: u32,
    /// Video: width and height snap to even numbers (yuv420p needs them).
    even: bool,
    drag: Option<CropDrag>,
}

impl CropBox {
    /// A box covering the whole picture.
    pub(crate) fn new(source: [u32; 2], even: bool) -> Self {
        let mut crop = Self { source, x: 0, y: 0, w: source[0], h: source[1], even, drag: None };
        crop.set(0.0, 0.0, source[0] as f32, source[1] as f32);
        crop
    }

    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// True when the box covers the whole picture (so there is nothing to crop).
    pub(crate) fn is_full(&self) -> bool {
        let slack = if self.even { 1 } else { 0 };
        self.x == 0 && self.y == 0 && self.w + slack >= self.source[0] && self.h + slack >= self.source[1]
    }

    /// The box as a Yut crop (top-left corner given).
    pub(crate) fn yut_crop(&self) -> yut::Crop {
        yut::Crop { w: self.w, h: self.h, pos: Some((self.x, self.y)) }
    }

    /// Set the box from picture coordinates: rounded, kept inside the picture,
    /// at least MIN_SIDE, and even-sized for video.
    fn set(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let (sw, sh) = (self.source[0] as f32, self.source[1] as f32);
        let w = w.clamp(MIN_SIDE.min(sw), sw);
        let h = h.clamp(MIN_SIDE.min(sh), sh);
        let x = x.clamp(0.0, sw - w);
        let y = y.clamp(0.0, sh - h);

        let mut wi = w.round() as u32;
        let mut hi = h.round() as u32;
        let xi = (x.round() as u32).min(self.source[0].saturating_sub(wi));
        let yi = (y.round() as u32).min(self.source[1].saturating_sub(hi));
        wi = wi.min(self.source[0] - xi);
        hi = hi.min(self.source[1] - yi);

        if self.even {
            wi = (wi & !1).max(2.min(self.source[0] & !1));
            hi = (hi & !1).max(2.min(self.source[1] & !1));
        }

        (self.x, self.y, self.w, self.h) = (xi, yi, wi.max(1), hi.max(1));
    }

    /// Exact numbers: W, H, X, Y fields. Returns true if one changed.
    pub(crate) fn fields(&mut self, ui: &mut egui::Ui) -> bool {
        let (mut x, mut y, mut w, mut h) = (self.x, self.y, self.w, self.h);
        let step = if self.even { 2.0 } else { 1.0 };
        let mut changed = false;

        ui.horizontal(|ui| {
            ui.label("Size");
            changed |= ui
                .add(egui::DragValue::new(&mut w).range(1..=self.source[0]).speed(step))
                .changed();
            ui.label("×");
            changed |= ui
                .add(egui::DragValue::new(&mut h).range(1..=self.source[1]).speed(step))
                .changed();
            ui.add_space(8.0);
            ui.label("Position");
            changed |= ui
                .add(egui::DragValue::new(&mut x).range(0..=self.source[0]).speed(1.0))
                .changed();
            ui.label(",");
            changed |= ui
                .add(egui::DragValue::new(&mut y).range(0..=self.source[1]).speed(1.0))
                .changed();
        });

        if changed {
            // Keep the size the user typed: move the box back in if it now runs off the edge.
            let w = w.min(self.source[0]) as f32;
            let h = h.min(self.source[1]) as f32;
            self.set(x as f32, y as f32, w, h);
        }

        changed
    }

    /// Handles dragging and painting. `view` is the area the picture is shown
    /// in, `image` where the whole picture sits on screen (it may be bigger than
    /// `view` when zoomed in). Returns how far to pan, for Ctrl+drag.
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, view: Rect, image: Rect) -> Vec2 {
        let ctx = ui.ctx().clone();
        let mut pan = Vec2::ZERO;

        if image.width() <= 0.0 || image.height() <= 0.0 {
            return pan;
        }

        let scale = Vec2::new(
            image.width() / self.source[0] as f32,
            image.height() / self.source[1] as f32,
        );
        let to_picture = |p: Pos2| -> Vec2 { (p - image.min) / scale };
        let to_screen = |v: Vec2| -> Pos2 { image.min + v * scale };

        let area = image.expand(GRAB_TOLERANCE).intersect(view);
        // Drag only: plain clicks still reach the picture underneath (pause,
        // double-click, the context menu).
        let response = ui.interact(area, ui.id().with("crop-box"), egui::Sense::drag());
        let (shift, ctrl) = ctx.input(|i| (i.modifiers.shift, i.modifiers.ctrl));

        let screen_box = Rect::from_min_max(
            to_screen(Vec2::new(self.x as f32, self.y as f32)),
            to_screen(Vec2::new((self.x + self.w) as f32, (self.y + self.h) as f32)),
        );

        if response.drag_started_by(egui::PointerButton::Primary) {
            let press = ctx
                .input(|i| i.pointer.press_origin())
                .or_else(|| response.interact_pointer_pos());

            if let Some(press) = press {
                let new = Grab::New { anchor: clamp_to(to_picture(press), self.source) };
                let grab = if ctrl {
                    Grab::Pan
                } else {
                    match grab_at(press, screen_box) {
                        // A box over the whole picture can't move: drawing is what you want.
                        Some(Grab::Move) if self.is_full() => new,
                        Some(grab) => grab,
                        None => new,
                    }
                };

                self.drag = Some(CropDrag {
                    grab,
                    start: [self.x as f32, self.y as f32, self.w as f32, self.h as f32],
                    origin: to_picture(press),
                });
            }
        }

        if let Some(drag) = self.drag {
            if response.dragged_by(egui::PointerButton::Primary) {
                if let Some(pointer) = response.interact_pointer_pos() {
                    if drag.grab == Grab::Pan {
                        pan = response.drag_delta();
                    } else {
                        let now = to_picture(pointer);
                        self.apply_drag(drag, now, shift);
                    }
                }
            }

            if response.drag_stopped() || !ctx.input(|i| i.pointer.primary_down()) {
                self.drag = None;
            }
        }

        // Cursor: what a drag would do from here.
        let cursor_grab = self.drag.map(|drag| drag.grab).or_else(|| {
            let full = self.is_full();
            response.hover_pos().map(|p| {
                if ctrl {
                    Grab::Pan
                } else {
                    match grab_at(p, screen_box) {
                        Some(Grab::Move) if full => Grab::New { anchor: Vec2::ZERO },
                        Some(grab) => grab,
                        None => Grab::New { anchor: Vec2::ZERO },
                    }
                }
            })
        });

        if let Some(grab) = cursor_grab {
            if response.hovered() || self.drag.is_some() {
                ctx.set_cursor_icon(cursor_for(grab));
            }
        }

        self.paint(ui.painter(), view, image, to_screen);
        pan
    }

    fn apply_drag(&mut self, drag: CropDrag, now: Vec2, shift: bool) {
        let (sw, sh) = (self.source[0] as f32, self.source[1] as f32);
        let [sx, sy, swid, shei] = drag.start;
        let delta = now - drag.origin;

        match drag.grab {
            Grab::Pan => {}
            Grab::Move => self.set(sx + delta.x, sy + delta.y, swid, shei),
            Grab::New { anchor } => {
                let now = clamp_to(now, self.source);
                let mut d = now - anchor;

                if shift {
                    // A square, as big as the pointer and the picture allow.
                    let room_x = if d.x >= 0.0 { sw - anchor.x } else { anchor.x };
                    let room_y = if d.y >= 0.0 { sh - anchor.y } else { anchor.y };
                    let side = d.x.abs().max(d.y.abs()).min(room_x).min(room_y);
                    d = Vec2::new(side.copysign(d.x), side.copysign(d.y));
                }

                let min = anchor.min(anchor + d);
                self.set(min.x, min.y, d.x.abs(), d.y.abs());
            }
            Grab::Resize { left, right, top, bottom } => {
                let (mut l, mut t, mut r, mut b) = (sx, sy, sx + swid, sy + shei);

                if left {
                    l = (l + delta.x).clamp(0.0, r - MIN_SIDE);
                }
                if right {
                    r = (r + delta.x).clamp(l + MIN_SIDE, sw);
                }
                if top {
                    t = (t + delta.y).clamp(0.0, b - MIN_SIDE);
                }
                if bottom {
                    b = (b + delta.y).clamp(t + MIN_SIDE, sh);
                }

                if shift && swid > 0.0 && shei > 0.0 {
                    let ratio = swid / shei;
                    let horizontal = left || right;
                    let vertical = top || bottom;

                    if horizontal && vertical {
                        // Corner: the opposite corner stays put; follow the bigger change.
                        let (ax, ay) = (if left { r } else { l }, if top { b } else { t });
                        let room_w = if left { ax } else { sw - ax };
                        let room_h = if top { ay } else { sh - ay };
                        let (w, h) = (r - l, b - t);
                        let mut w = if w / ratio > h { w } else { h * ratio };
                        w = w.min(room_w).min(room_h * ratio).max(MIN_SIDE);
                        let h = w / ratio;
                        (l, r) = if left { (ax - w, ax) } else { (ax, ax + w) };
                        (t, b) = if top { (ay - h, ay) } else { (ay, ay + h) };
                    } else if horizontal {
                        // Side edge: the height follows, staying centred.
                        let cy = sy + shei / 2.0;
                        let ax = if left { r } else { l };
                        let room_w = if left { ax } else { sw - ax };
                        let room_h = 2.0 * cy.min(sh - cy);
                        let w = (r - l).min(room_w).min(room_h * ratio).max(MIN_SIDE);
                        let h = w / ratio;
                        (l, r) = if left { (ax - w, ax) } else { (ax, ax + w) };
                        (t, b) = (cy - h / 2.0, cy + h / 2.0);
                    } else {
                        let cx = sx + swid / 2.0;
                        let ay = if top { b } else { t };
                        let room_h = if top { ay } else { sh - ay };
                        let room_w = 2.0 * cx.min(sw - cx);
                        let h = (b - t).min(room_h).min(room_w / ratio).max(MIN_SIDE);
                        let w = h * ratio;
                        (t, b) = if top { (ay - h, ay) } else { (ay, ay + h) };
                        (l, r) = (cx - w / 2.0, cx + w / 2.0);
                    }
                }

                self.set(l, t, r - l, b - t);
            }
        }
    }

    fn paint(&self, painter: &egui::Painter, view: Rect, image: Rect, to_screen: impl Fn(Vec2) -> Pos2) {
        let visible = image.intersect(view);
        let painter = painter.with_clip_rect(visible);
        let boxed = Rect::from_min_max(
            to_screen(Vec2::new(self.x as f32, self.y as f32)),
            to_screen(Vec2::new((self.x + self.w) as f32, (self.y + self.h) as f32)),
        );

        // Dim everything outside the box.
        let shade = egui::Color32::from_black_alpha(150);
        let outside = [
            Rect::from_min_max(image.min, Pos2::new(image.max.x, boxed.min.y)),
            Rect::from_min_max(Pos2::new(image.min.x, boxed.max.y), image.max),
            Rect::from_min_max(Pos2::new(image.min.x, boxed.min.y), Pos2::new(boxed.min.x, boxed.max.y)),
            Rect::from_min_max(Pos2::new(boxed.max.x, boxed.min.y), Pos2::new(image.max.x, boxed.max.y)),
        ];
        for part in outside {
            if part.is_positive() {
                painter.rect_filled(part, 0.0, shade);
            }
        }

        // Rule of thirds while dragging.
        if self.drag.is_some() {
            let faint = egui::Stroke::new(1.0, egui::Color32::from_white_alpha(70));
            for i in 1..3 {
                let fx = boxed.min.x + boxed.width() * i as f32 / 3.0;
                let fy = boxed.min.y + boxed.height() * i as f32 / 3.0;
                painter.line_segment([Pos2::new(fx, boxed.min.y), Pos2::new(fx, boxed.max.y)], faint);
                painter.line_segment([Pos2::new(boxed.min.x, fy), Pos2::new(boxed.max.x, fy)], faint);
            }
        }

        // A dark line under a white one shows on any picture.
        painter.rect_stroke(boxed, 0.0, egui::Stroke::new(3.0, egui::Color32::from_black_alpha(160)), egui::StrokeKind::Middle);
        painter.rect_stroke(boxed, 0.0, egui::Stroke::new(1.0, egui::Color32::WHITE), egui::StrokeKind::Middle);

        // Tabs sticking into the box: easy to grab even at the window's edge.
        let tabs = handle_tabs(boxed);
        for (tab, _, _) in &tabs {
            painter.rect_filled(*tab, 2.0, egui::Color32::WHITE);
            painter.rect_stroke(*tab, 2.0, egui::Stroke::new(1.0, egui::Color32::from_black_alpha(200)), egui::StrokeKind::Outside);
        }

        let c = boxed.center();
        for point in [
            boxed.left_top(),
            boxed.right_top(),
            boxed.left_bottom(),
            boxed.right_bottom(),
            Pos2::new(c.x, boxed.min.y),
            Pos2::new(c.x, boxed.max.y),
            Pos2::new(boxed.min.x, c.y),
            Pos2::new(boxed.max.x, c.y),
        ] {
            if !tabs.is_empty() {
                break;
            }
            let handle = Rect::from_center_size(point, Vec2::splat(HANDLE_SIZE));
            painter.rect_filled(handle, 1.0, egui::Color32::WHITE);
            painter.rect_stroke(handle, 1.0, egui::Stroke::new(1.0, egui::Color32::BLACK), egui::StrokeKind::Outside);
        }

        // The size, just above the box (or inside it at the top of the picture).
        let text = format!("{} × {}", self.w, self.h);
        let font = FontId::proportional(13.0);
        let galley = painter.layout_no_wrap(text, font, egui::Color32::WHITE);
        let size = galley.size() + Vec2::new(10.0, 4.0);
        let mut at = Pos2::new(boxed.min.x, boxed.min.y - size.y - 4.0);
        if at.y < visible.min.y {
            at.y = boxed.min.y + 4.0;
        }
        at.x = at.x.clamp(visible.min.x, (visible.max.x - size.x).max(visible.min.x));
        let label = Rect::from_min_size(at, size);
        painter.rect_filled(label, 4.0, egui::Color32::from_black_alpha(190));
        painter.galley(label.min + Vec2::new(5.0, 2.0), galley, egui::Color32::WHITE);
    }
}

fn clamp_to(v: Vec2, source: [u32; 2]) -> Vec2 {
    Vec2::new(v.x.clamp(0.0, source[0] as f32), v.y.clamp(0.0, source[1] as f32))
}

/// What the pointer at `p` would grab on the box (None: outside it, so a new box).
fn grab_at(p: Pos2, boxed: Rect) -> Option<Grab> {
    // The tabs first: they reach further into the box than the edges do.
    if let Some((_, _, grab)) = handle_tabs(boxed).into_iter().find(|(_, zone, _)| zone.contains(p)) {
        return Some(grab);
    }

    let t = GRAB_TOLERANCE;
    let within_y = p.y >= boxed.min.y - t && p.y <= boxed.max.y + t;
    let within_x = p.x >= boxed.min.x - t && p.x <= boxed.max.x + t;

    // On a small box the edges would overlap: the nearer one wins.
    let left = within_y && (p.x - boxed.min.x).abs() <= t && (p.x - boxed.min.x).abs() <= (p.x - boxed.max.x).abs();
    let right = within_y && !left && (p.x - boxed.max.x).abs() <= t;
    let top = within_x && (p.y - boxed.min.y).abs() <= t && (p.y - boxed.min.y).abs() <= (p.y - boxed.max.y).abs();
    let bottom = within_x && !top && (p.y - boxed.max.y).abs() <= t;

    if left || right || top || bottom {
        Some(Grab::Resize { left, right, top, bottom })
    } else if boxed.contains(p) {
        Some(Grab::Move)
    } else {
        None
    }
}

/// The handle tabs inside the box's corners and edge middles: (drawn, grab zone, what it grabs).
/// None on a small box (the plain square handles are drawn then).
fn handle_tabs(boxed: Rect) -> Vec<(Rect, Rect, Grab)> {
    const LONG: f32 = 34.0;
    const THICK: f32 = 8.0;
    const REACH: f32 = 24.0;

    if boxed.width() < 90.0 || boxed.height() < 90.0 {
        return Vec::new();
    }

    let (l, r, t, b) = (boxed.left(), boxed.right(), boxed.top(), boxed.bottom());
    let c = boxed.center();
    let resize = |left, right, top, bottom| Grab::Resize { left, right, top, bottom };
    let mut tabs = Vec::new();

    // Edge middles: a bar lying along the edge, just inside it.
    tabs.push((Rect::from_center_size(Pos2::new(c.x, t + 1.0 + THICK / 2.0), Vec2::new(LONG, THICK)),
               Rect::from_min_max(Pos2::new(c.x - LONG, t), Pos2::new(c.x + LONG, t + REACH)), resize(false, false, true, false)));
    tabs.push((Rect::from_center_size(Pos2::new(c.x, b - 1.0 - THICK / 2.0), Vec2::new(LONG, THICK)),
               Rect::from_min_max(Pos2::new(c.x - LONG, b - REACH), Pos2::new(c.x + LONG, b)), resize(false, false, false, true)));
    tabs.push((Rect::from_center_size(Pos2::new(l + 1.0 + THICK / 2.0, c.y), Vec2::new(THICK, LONG)),
               Rect::from_min_max(Pos2::new(l, c.y - LONG), Pos2::new(l + REACH, c.y + LONG)), resize(true, false, false, false)));
    tabs.push((Rect::from_center_size(Pos2::new(r - 1.0 - THICK / 2.0, c.y), Vec2::new(THICK, LONG)),
               Rect::from_min_max(Pos2::new(r - REACH, c.y - LONG), Pos2::new(r, c.y + LONG)), resize(false, true, false, false)));

    // Corners: an L of two short bars along both edges.
    for (x, y, dx, dy, left, top) in [(l, t, 1.0, 1.0, true, true), (r, t, -1.0, 1.0, false, true), (l, b, 1.0, -1.0, true, false), (r, b, -1.0, -1.0, false, false)] {
        let corner = Pos2::new(x + dx, y + dy);
        let along_x = Rect::from_two_pos(corner, corner + Vec2::new(dx * LONG * 0.8, dy * THICK));
        let along_y = Rect::from_two_pos(corner, corner + Vec2::new(dx * THICK, dy * LONG * 0.8));
        let zone = Rect::from_two_pos(Pos2::new(x, y), Pos2::new(x + dx * (REACH + 6.0), y + dy * (REACH + 6.0)));
        let grab = resize(left, !left, top, !top);
        tabs.push((along_x, zone, grab));
        tabs.push((along_y, zone, grab));
    }

    tabs
}

fn cursor_for(grab: Grab) -> egui::CursorIcon {
    use egui::CursorIcon as C;

    match grab {
        Grab::Move => C::Move,
        Grab::Pan => C::Grab,
        Grab::New { .. } => C::Crosshair,
        Grab::Resize { left, right, top, bottom } => match (left || right, top || bottom) {
            (true, true) if (left && top) || (right && bottom) => C::ResizeNwSe,
            (true, true) => C::ResizeNeSw,
            (true, false) => C::ResizeHorizontal,
            _ => C::ResizeVertical,
        },
    }
}

/// Picture size after the EXIF orientation is applied, read from the header only.
pub(crate) fn oriented_dimensions(path: &Path) -> Option<[u32; 2]> {
    let mut decoder = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let turned = matches!(
        orientation,
        Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH
    );
    Some(if turned { [h, w] } else { [w, h] })
}

/// The name the crop of `source` gets (the first free one; see [`crop_output_paths`]).
pub(crate) fn crop_output_path(source: &Path) -> PathBuf {
    crop_output_paths(source).find(|path| !name_taken(path)).expect("endless names")
}

/// `photo.jpg` -> `photo-crop.jpg`, then `photo-crop (1).jpg`, `photo-crop (2).jpg`...
fn crop_output_paths(source: &Path) -> impl Iterator<Item = PathBuf> {
    let folder = source.parent().unwrap_or(Path::new(".")).to_path_buf();
    let stem = source
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".to_owned());
    let extension = source
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();

    (0..).map(move |counter| {
        folder.join(match counter {
            0 => format!("{stem}-crop{extension}"),
            _ => format!("{stem}-crop ({counter}){extension}"),
        })
    })
}

/// Crop an image file and save the result next to it in the same format.
/// JPEG is saved at quality 95. Runs on a worker thread.
pub(crate) fn save_cropped(source: &Path, output: &Path, rect: [u32; 4]) -> Result<(), BoxError> {
    use image::ImageEncoder;

    let [x, y, w, h] = rect;
    let picture = load_oriented(source)?;

    if x + w > picture.width() || y + h > picture.height() {
        return Err("The crop is outside the picture (did the file change?)".into());
    }

    let cropped = picture.crop_imm(x, y, w, h);
    let format = sniff_format(source)?;
    let file = || -> Result<std::io::BufWriter<File>, BoxError> { Ok(std::io::BufWriter::new(File::create(output)?)) };

    let written: Result<(), BoxError> = (|| {
        match format {
            image::ImageFormat::Jpeg => {
                let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(file()?, 95);
                if let Some(profile) = rgb_profile(source) {
                    let _ = encoder.set_icc_profile(profile);
                }
                flatten_on_white(&cropped).write_with_encoder(encoder)?;
            }
            image::ImageFormat::Png => {
                let mut encoder = image::codecs::png::PngEncoder::new(file()?);
                if let Some(profile) = rgb_profile(source) {
                    let _ = encoder.set_icc_profile(profile);
                }
                cropped.write_with_encoder(encoder)?;
            }
            image::ImageFormat::Tiff | image::ImageFormat::Tga | image::ImageFormat::Qoi => {
                cropped.save_with_format(output, format)?;
            }
            image::ImageFormat::WebP | image::ImageFormat::Bmp | image::ImageFormat::Gif => {
                // These encoders want plain 8-bit RGBA (WebP is saved lossless).
                image::DynamicImage::ImageRgba8(cropped.to_rgba8()).save_with_format(output, format)?;
            }
            other => return Err(format!("Crops can't be saved as {other:?}").into()),
        }
        Ok(())
    })();

    if written.is_err() {
        let _ = fs::remove_file(output);
    }

    written
}

/// Animations that can be cropped (through ffmpeg).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Animation {
    Gif,
    Apng,
}

/// What kind of animation `path` is. Err: an animation we can't crop (WebP).
pub(crate) fn animation_kind(path: &Path) -> Result<Animation, String> {
    match sniff_format(path).map_err(|error| error.to_string())? {
        image::ImageFormat::Gif => Ok(Animation::Gif),
        image::ImageFormat::Png => Ok(Animation::Apng),
        image::ImageFormat::WebP => Err("Animated WebP can't be cropped: convert it to GIF first".to_owned()),
        _ => Err("This animation can't be cropped".to_owned()),
    }
}

/// The ffmpeg arguments (after the input) that crop an animation and write it
/// out the same kind. Every frame keeps its own delay (passthrough), and it loops forever.
/// `last_delay` is the last frame's delay: it has to be spelled out, or ffmpeg guesses.
fn animation_args(kind: Animation, rect: [u32; 4], last_delay: Duration) -> Vec<String> {
    let [x, y, w, h] = rect;
    let crop = format!("crop={w}:{h}:{x}:{y}");
    let mut args: Vec<String> = Vec::new();

    match kind {
        Animation::Gif => {
            // One palette made for the whole cropped animation, keeping transparency.
            args.push("-filter_complex".into());
            args.push(format!(
                "[0:v]{crop},split[a][b];[a]palettegen=stats_mode=full[p];[b][p]paletteuse=dither=sierra2_4a"
            ));
            args.extend(["-fps_mode", "passthrough", "-loop", "0"].map(String::from));
            // GIF counts delays in hundredths of a second.
            args.push("-final_delay".into());
            args.push(format!("{}", (last_delay.as_millis() as f64 / 10.0).round() as u64));
            args.extend(["-f", "gif"].map(String::from));
        }
        Animation::Apng => {
            args.push("-vf".into());
            args.push(crop);
            args.extend(["-fps_mode", "passthrough", "-plays", "0"].map(String::from));
            args.push("-final_delay".into());
            args.push(format!("{:.3}", last_delay.as_secs_f64()));
            args.extend(["-f", "apng"].map(String::from));
        }
    }

    args
}

/// Crop a GIF or animated PNG with ffmpeg. Runs on a worker thread.
pub(crate) fn save_cropped_animation(
    ffmpeg: &str,
    source: &Path,
    output: &Path,
    kind: Animation,
    rect: [u32; 4],
    last_delay: Duration,
) -> Result<(), BoxError> {
    let mut command = std::process::Command::new(ffmpeg);
    command
        // -y: over the empty file that holds the name.
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(source)
        .args(animation_args(kind, rect, last_delay))
        .arg(output)
        .stdin(std::process::Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: no console window flashing up.
        command.creation_flags(0x0800_0000);
    }

    let result = match command.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stderr);
            let tail: String = text.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
            Err(format!("ffmpeg failed: {}", tail.trim()).into())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err("ffmpeg not found: set its path in Settings".into())
        }
        Err(error) => Err(error.into()),
    };

    let ok = fs::metadata(output).map(|m| m.len() > 0).unwrap_or(false);

    if result.is_err() || !ok {
        let _ = fs::remove_file(output);
    }

    result.and_then(|()| if ok { Ok(()) } else { Err("ffmpeg made no file".into()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_box_and_even_snapping() {
        let crop = CropBox::new([1281, 721], true);
        assert_eq!((crop.w, crop.h), (1280, 720));
        assert!(crop.is_full());

        let mut crop = CropBox::new([100, 100], false);
        crop.set(10.4, 20.6, 33.0, 41.0);
        assert_eq!((crop.x, crop.y, crop.w, crop.h), (10, 21, 33, 41));
        assert!(!crop.is_full());
        assert_eq!(crop.yut_crop().arg(), "33x41+10+21");
    }

    #[test]
    fn box_stays_inside() {
        let mut crop = CropBox::new([100, 50], false);
        crop.set(90.0, 40.0, 30.0, 30.0);
        assert!(crop.x + crop.w <= 100 && crop.y + crop.h <= 50);
        crop.set(-5.0, -5.0, 500.0, 500.0);
        assert_eq!((crop.x, crop.y, crop.w, crop.h), (0, 0, 100, 50));
    }

    #[test]
    fn shift_keeps_the_shape() {
        let mut crop = CropBox::new([1000, 1000], false);
        crop.set(100.0, 100.0, 200.0, 100.0);
        let drag = CropDrag {
            grab: Grab::Resize { left: false, right: true, top: false, bottom: true },
            start: [100.0, 100.0, 200.0, 100.0],
            origin: Vec2::new(300.0, 200.0),
        };
        crop.apply_drag(drag, Vec2::new(500.0, 210.0), true);
        assert_eq!((crop.x, crop.y), (100, 100));
        assert_eq!((crop.w, crop.h), (400, 200));
    }

    #[test]
    fn new_box_square_with_shift() {
        let mut crop = CropBox::new([1000, 1000], false);
        let drag = CropDrag { grab: Grab::New { anchor: Vec2::new(500.0, 500.0) }, start: [0.0; 4], origin: Vec2::new(500.0, 500.0) };
        crop.apply_drag(drag, Vec2::new(300.0, 450.0), true);
        assert_eq!((crop.x, crop.y, crop.w, crop.h), (300, 300, 200, 200));
    }

    #[test]
    fn animation_arguments() {
        let gif = animation_args(Animation::Gif, [270, 165, 540, 405], Duration::from_millis(600));
        assert!(gif[1].starts_with("[0:v]crop=540:405:270:165,"));
        assert!(gif.windows(2).any(|w| w[0] == "-final_delay" && w[1] == "60"));
        let apng = animation_args(Animation::Apng, [1, 2, 30, 40], Duration::from_millis(100));
        assert_eq!(apng[1], "crop=30:40:1:2");
        assert!(apng.windows(2).any(|w| w[0] == "-final_delay" && w[1] == "0.100"));
    }

    #[test]
    fn output_names() {
        let dir = std::env::temp_dir().join(format!("yuva-crop-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let source = dir.join("photo.jpg");
        assert_eq!(crop_output_path(&source), dir.join("photo-crop.jpg"));
        fs::write(dir.join("photo-crop.jpg"), b"x").unwrap();
        assert_eq!(crop_output_path(&source), dir.join("photo-crop (1).jpg"));
        fs::write(dir.join("photo-crop (1).jpg"), b"x").unwrap();
        assert_eq!(crop_output_path(&source), dir.join("photo-crop (2).jpg"));
        let _ = fs::remove_dir_all(&dir);
    }
}

// ---------------------------------------------------------------------------
// Cropping images (File operation > Crop, or C)
// ---------------------------------------------------------------------------

pub(crate) struct ImageCrop {
    path: PathBuf,
    cbox: CropBox,
    /// GIF / APNG (cropped with ffmpeg), with the last frame's delay.
    animation: Option<(Animation, Duration)>,
    /// A save in progress: the output path and the result.
    saving: Option<(PathBuf, Receiver<Result<(), String>>)>,
}

impl Yuva {
    /// True while a crop box is on screen (the picture's drag-out is off then).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn crop_active(&self) -> bool {
        if self.video_active {
            self.editor.open && self.editor.crop_enabled && self.editor.crop.is_some()
        } else {
            self.image_crop.is_some()
        }
    }

    /// C or File operation > Crop. Videos crop in the Editor; images get a box
    /// and the crop settings in the edit panel. Pressing it again closes the image crop.
    pub(crate) fn request_crop(&mut self, ctx: &egui::Context) {
        if self.video_active {
            if self.editor.open && self.editor.crop_enabled {
                self.editor.crop_enabled = false;
            } else {
                self.editor.open = true;
                self.editor.crop_enabled = true;
            }
            ctx.request_repaint();
            return;
        }

        if self.image_crop.take().is_some() {
            ctx.request_repaint();
            return;
        }

        if self.files.get(self.current_file).is_some_and(|p| crate::decode::is_svg(p)) {
            self.set_notice("SVG drawings can't be cropped here", NOTICE_ERROR);
            ctx.request_repaint();
            return;
        }

        let Some(path) = self.files.get(self.current_file).cloned() else {
            return;
        };

        let animation = match self.current.as_ref().filter(|current| current.frames.len() > 1) {
            None => None,
            Some(current) => match animation_kind(&path) {
                Ok(kind) => Some((kind, current.frames.last().map(|frame| frame.delay).unwrap_or(Duration::from_millis(100)))),
                Err(error) => {
                    self.set_notice(error, NOTICE_ERROR);
                    return;
                }
            },
        };

        let Some(size) = oriented_dimensions(&path) else {
            self.set_notice("This file can't be cropped", NOTICE_ERROR);
            return;
        };

        self.image_crop = Some(ImageCrop { path, cbox: CropBox::new(size, false), animation, saving: None });
        ctx.request_repaint();
    }

    /// Draws the crop box (if any) over the picture; returns a pan for Ctrl+drag.
    pub(crate) fn show_crop_overlay(&mut self, ui: &mut egui::Ui, view: Rect, image: Rect) -> Vec2 {
        let current = self.files.get(self.current_file);

        let cbox = if self.video_active {
            if self.editor.open && self.editor.crop_enabled {
                self.editor.crop.as_mut()
            } else {
                None
            }
        } else {
            self.image_crop
                .as_mut()
                .filter(|crop| Some(&crop.path) == current && crop.saving.is_none())
                .map(|crop| &mut crop.cbox)
        };

        match cbox {
            Some(cbox) => {
                let pan = cbox.show(ui, view, image);
                if cbox.dragging() {
                    ui.ctx().request_repaint();
                }
                pan
            }
            None => Vec2::ZERO,
        }
    }

    /// Enter or the Crop button: save `name-crop.ext` next to the image.
    pub(crate) fn save_image_crop(&mut self, ctx: &egui::Context) {
        let Some(crop) = self.image_crop.as_mut() else {
            return;
        };

        if crop.saving.is_some() {
            return;
        }

        if crop.cbox.is_full() {
            self.set_notice("The box covers the whole picture: nothing to crop", NOTICE_SHORT);
            return;
        }

        let source = crop.path.clone();
        // The name is taken at once, so nothing else can end up in the way (or be written over).
        let output = match claim_name(crop_output_paths(&source)) {
            Ok(output) => output,
            Err(error) => {
                tracing::error!(error = %error, "Could not make a file for the crop");
                self.set_notice(format!("Could not save the crop: {error}"), NOTICE_ERROR);
                return;
            }
        };
        let rect = [crop.cbox.x, crop.cbox.y, crop.cbox.w, crop.cbox.h];
        let animation = crop.animation;
        let ffmpeg = find_ffmpeg(&self.settings.ffmpeg_path);
        let (tx, rx) = mpsc::channel();
        let thread_ctx = ctx.clone();
        let thread_output = output.clone();

        tracing::info!(source = %source.display(), output = %output.display(), ?rect, "Saving crop");

        std::thread::spawn(move || {
            let result = match animation {
                Some((kind, last_delay)) => {
                    save_cropped_animation(&ffmpeg, &source, &thread_output, kind, rect, last_delay)
                }
                None => save_cropped(&source, &thread_output, rect),
            }
            .map_err(|error| error.to_string());
            if result.is_err() {
                let _ = fs::remove_file(&thread_output);
            }
            let _ = tx.send(result);
            thread_ctx.request_repaint();
        });

        crop.saving = Some((output, rx));
    }

    /// Drops a crop box that no longer belongs on screen, and finishes a save.
    /// (The crop's controls are in the edit panel.)
    pub(crate) fn show_image_crop(&mut self, ctx: &egui::Context) {
        // Another file (or the folder view, or a video) took over: drop the box.
        let current = self.files.get(self.current_file).cloned();
        if self.image_crop.as_ref().is_some_and(|crop| {
            crop.saving.is_none() && (self.video_active || self.gallery.is_some() || current.as_ref() != Some(&crop.path))
        }) {
            self.image_crop = None;
        }

        // A save finished?
        let finished = self.image_crop.as_ref().and_then(|crop| {
            let (output, rx) = crop.saving.as_ref()?;
            match rx.try_recv() {
                Ok(result) => Some((output.clone(), result)),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some((output.clone(), Err("it stopped unexpectedly".to_owned()))),
            }
        });

        if let Some((output, result)) = finished {
            match result {
                Ok(()) => {
                    self.image_crop = None;
                    self.set_notice(format!("Saved {}", file_name(&output)), NOTICE_SHORT);
                    // So the new file shows up when browsing.
                    self.refresh_files(ctx, false);
                }
                Err(error) => {
                    tracing::error!(error = %error, "Could not save the crop");
                    if let Some(crop) = self.image_crop.as_mut() {
                        crop.saving = None;
                    }
                    self.set_notice(format!("Could not save the crop: {error}"), NOTICE_ERROR);
                }
            }
        }
    }

    /// The crop's part of the edit panel for pictures (see edit_panel.rs).
    pub(crate) fn crop_panel_ui(&mut self, ui: &mut egui::Ui) {
        let Some(crop) = self.image_crop.as_mut() else {
            return;
        };

        let mut save = false;
        let mut cancel = false;
        let saving = crop.saving.is_some();
        let target = crop_output_path(&crop.path);
        let animated = crop.animation.is_some();

        cancel |= crate::edit_panel::close_button(ui);

        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(ui.available_width() - crate::edit_panel::CLOSE_ROOM);
            ui.strong("Crop").on_hover_text(
                "Drag on the picture to draw a box, drag its edges to resize. Shift keeps the shape, Ctrl+drag pans",
            );
            ui.add_space(6.0);

            ui.add_enabled_ui(!saving, |ui| {
                crop.cbox.fields(ui);
            });

            ui.add_space(12.0);

            if saving {
                ui.spinner();
                ui.label(if animated { "Cropping the animation..." } else { "Saving..." });
            } else {
                let crop_button = egui::Button::new(egui::RichText::new("Crop").strong()).min_size(Vec2::new(64.0, 0.0));

                if ui.add_enabled(!crop.cbox.is_full(), crop_button).on_hover_text("Enter").clicked() {
                    save = true;
                }

                if ui.button("Cancel").on_hover_text("Esc").clicked() {
                    cancel = true;
                }

                ui.weak(format!("Saves as {}", file_name(&target)));
            }
        });

        if save {
            let ctx = ui.ctx().clone();
            self.save_image_crop(&ctx);
        }

        if cancel && !saving {
            self.image_crop = None;
        }
    }
}
