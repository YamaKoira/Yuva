//! Linux: the same drag-out calls the `drag` crate gives us on Windows, done
//! on Wayland with wl_dnd. Only the detached (non-blocking) drag exists here;
//! the blocking one is Windows' and is never started on Linux.

#![allow(dead_code)]

use std::{path::PathBuf, sync::mpsc};

use crate::wl_dnd;

#[derive(Debug, Clone, Copy)]
pub enum DragResult {
    Dropped,
    Cancel,
}

/// How a drag ended. `effect` uses Windows' numbers: 1 = copy, 2 = move (or
/// "maybe moved": Dolphin can still ask the user after the drop).
#[derive(Debug, Clone, Copy)]
pub struct DetachedDrop {
    pub result: DragResult,
    pub effect: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum DragMode {
    #[default]
    Move,
    Copy,
}

/// What follows the cursor.
pub enum Image {
    /// Encoded picture (Windows passes a transparent 1x1 PNG): a drawn file card is used instead.
    Raw(Vec<u8>),
    /// Unpremultiplied RGBA.
    Rgba { width: u32, height: u32, rgba: Vec<u8> },
}

pub enum DragItem {
    Files(Vec<PathBuf>),
}

#[derive(Default)]
pub struct Options {
    pub mode: DragMode,
}

pub struct CursorPosition;

/// Windows' right-click copy/move toggle; Wayland picks the action with Ctrl/Shift itself.
pub fn set_toggle_mode(_mode: u8) {}

pub fn last_drop_effect() -> u32 {
    0
}

/// The blocking drag: Windows only.
pub fn start_drag<F: Fn(DragResult, CursorPosition) + Send + 'static>(
    _frame: &eframe::Frame,
    _item: DragItem,
    _image: Image,
    _on_drop: F,
    _options: Options,
) -> Result<(), String> {
    Err("not used on Linux".into())
}

/// Starts dragging `paths` out of the window and returns at once; the outcome
/// arrives on the receiver.
pub fn start_drag_detached(
    _frame: &eframe::Frame,
    paths: Vec<PathBuf>,
    image: Image,
) -> Result<mpsc::Receiver<Result<DetachedDrop, String>>, String> {
    let icon = match image {
        Image::Rgba { width, height, rgba } => wl_dnd::Icon { width, height, rgba, scale: 1 },
        Image::Raw(_) => wl_dnd::file_card_icon(paths.len(), [224, 96, 140], false),
    };
    let ended = wl_dnd::start_drag(&paths, Some(&icon), false)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let outcome = match ended.recv() {
            Ok(end) => Ok(DetachedDrop {
                result: if end.dropped { DragResult::Dropped } else { DragResult::Cancel },
                // Only a plain copy is sure to leave the file where it is.
                effect: match end.action {
                    wl_dnd::DragAction::Copy => 1,
                    _ => 2,
                },
            }),
            Err(_) => Err("the drag ended without a result".to_owned()),
        };
        let _ = tx.send(outcome);
    });
    Ok(rx)
}

/// A small thumbnail of a picture for the drag (unpremultiplied RGBA), at most `max` pixels across.
pub fn thumbnail(image: &eframe::egui::ColorImage, max: u32) -> Image {
    let [w, h] = image.size;
    let scale = (max as f32 / w.max(h).max(1) as f32).min(1.0);
    let (tw, th) = (((w as f32 * scale).round() as usize).max(1), ((h as f32 * scale).round() as usize).max(1));
    let mut rgba = Vec::with_capacity(tw * th * 4);
    for y in 0..th {
        for x in 0..tw {
            // Box filter over the source pixels this one covers.
            let (x0, x1) = (x * w / tw, ((x + 1) * w / tw).max(x * w / tw + 1).min(w));
            let (y0, y1) = (y * h / th, ((y + 1) * h / th).max(y * h / th + 1).min(h));
            let step_x = ((x1 - x0) / 4).max(1);
            let step_y = ((y1 - y0) / 4).max(1);
            let (mut acc, mut n) = ([0u32; 4], 0u32);
            for sy in (y0..y1).step_by(step_y) {
                for sx in (x0..x1).step_by(step_x) {
                    let p = image.pixels[sy * w + sx].to_srgba_unmultiplied();
                    for i in 0..4 {
                        acc[i] += p[i] as u32;
                    }
                    n += 1;
                }
            }
            rgba.extend(acc.map(|v| (v / n.max(1)) as u8));
        }
    }
    Image::Rgba { width: tw as u32, height: th as u32, rgba }
}
