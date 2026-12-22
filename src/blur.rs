//! Frosted glass: blurs whatever is already drawn in a part of the window
//! (picture, video, folder view), so text on top of it reads easily.
//!
//! Cheap: the area is copied to a quarter of its pixels, halved a few more
//! times and stretched back up ("dual Kawase", what KWin's blur does too), so
//! nearly all of the work happens on tiny pictures. It only runs when the
//! window is redrawn anyway. A graphics driver that can't do it just doesn't
//! blur: the caller paints its dark fill on top either way.

use eframe::{
    egui::{self, Rect},
    egui_glow,
    glow::{self, HasContext},
};
use std::sync::{Arc, Mutex};

/// How often the area is halved. One more doubles the blur's reach.
const LEVELS: usize = 4;

/// Shared with the paint callback, which runs later in the frame.
#[derive(Clone, Default)]
pub(crate) struct Blur(Arc<Mutex<State>>);

#[derive(Default)]
enum State {
    /// Made the first time it's needed.
    #[default]
    Unused,
    Ready(Gpu),
    Unavailable,
}

impl Blur {
    /// Blurs what is drawn in `rect` so far; what `painter` paints next goes on top.
    pub(crate) fn paint(&self, painter: &egui::Painter, rect: Rect) {
        let state = Arc::clone(&self.0);

        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                let area = info.viewport_in_pixels();
                let area = [area.left_px, area.from_bottom_px, area.width_px, area.height_px];
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());

                if matches!(*state, State::Unused) {
                    *state = match Gpu::new(painter.gl()) {
                        Ok(gpu) => State::Ready(gpu),
                        Err(error) => {
                            tracing::warn!(error = %error, "No blur behind the side panel");
                            State::Unavailable
                        }
                    };
                }

                if let State::Ready(gpu) = &mut *state {
                    if !gpu.blur(painter.gl(), area) {
                        tracing::warn!("The blur behind the side panel didn't work here; leaving it out");
                        *state = State::Unavailable;
                    }
                }
            })),
        });
    }
}

/// One of the smaller copies.
struct Level {
    texture: glow::Texture,
    target: glow::Framebuffer,
    size: [i32; 2],
}

struct Gpu {
    shrink: Pass,
    grow: Pass,
    /// Nothing in it (the shaders make their triangle themselves), but OpenGL wants one.
    vertices: glow::VertexArray,
    levels: Vec<Level>,
}

struct Pass {
    program: glow::Program,
    half_pixel: Option<glow::UniformLocation>,
}

/// One triangle that covers everything.
const VERTEX: &str = "
out vec2 uv;
void main() {
    uv = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
}";

const SHRINK: &str = "
in vec2 uv;
out vec4 color;
uniform sampler2D source;
uniform vec2 half_pixel;
void main() {
    vec2 h = half_pixel;
    vec3 sum = texture(source, uv).rgb * 4.0;
    sum += texture(source, uv - h).rgb;
    sum += texture(source, uv + h).rgb;
    sum += texture(source, uv + vec2(h.x, -h.y)).rgb;
    sum += texture(source, uv - vec2(h.x, -h.y)).rgb;
    color = vec4(sum / 8.0, 1.0);
}";

const GROW: &str = "
in vec2 uv;
out vec4 color;
uniform sampler2D source;
uniform vec2 half_pixel;
void main() {
    vec2 h = half_pixel;
    vec3 sum = texture(source, uv + vec2(-h.x * 2.0, 0.0)).rgb;
    sum += texture(source, uv + vec2(h.x * 2.0, 0.0)).rgb;
    sum += texture(source, uv + vec2(0.0, h.y * 2.0)).rgb;
    sum += texture(source, uv + vec2(0.0, -h.y * 2.0)).rgb;
    sum += texture(source, uv + vec2(-h.x, h.y)).rgb * 2.0;
    sum += texture(source, uv + vec2(h.x, h.y)).rgb * 2.0;
    sum += texture(source, uv + vec2(h.x, -h.y)).rgb * 2.0;
    sum += texture(source, uv + vec2(-h.x, -h.y)).rgb * 2.0;
    color = vec4(sum / 12.0, 1.0);
}";

impl Gpu {
    fn new(gl: &glow::Context) -> Result<Self, String> {
        let version = egui_glow::ShaderVersion::get(gl);

        if !version.is_new_shader_interface() {
            return Err("this OpenGL is too old".to_owned());
        }

        let head = format!(
            "{}{}",
            version.version_declaration(),
            if version.is_embedded() { "precision highp float;\n" } else { "" }
        );

        // SAFETY: plain OpenGL calls in the window's own context, which is current in a paint callback.
        unsafe {
            Ok(Self {
                shrink: Pass::new(gl, &head, SHRINK)?,
                grow: Pass::new(gl, &head, GROW)?,
                vertices: gl.create_vertex_array()?,
                levels: Vec::new(),
            })
        }
    }

    /// Blur `area` (left, bottom, width, height in pixels) of the framebuffer being drawn to. False: it didn't work.
    fn blur(&mut self, gl: &glow::Context, area: [i32; 4]) -> bool {
        let [left, bottom, width, height] = area;

        if width < 2 || height < 2 {
            return true;
        }

        // SAFETY: plain OpenGL calls with objects made in this same context. egui sets up its own state again
        // after a callback, except for the framebuffer, which is put back here.
        unsafe {
            // With multisampling the copy below isn't allowed (Yuva doesn't ask for it).
            if gl.get_parameter_i32(glow::SAMPLES) > 0 {
                return false;
            }

            // Whatever went wrong before this isn't this code's to report.
            while gl.get_error() != glow::NO_ERROR {}

            let window = gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.active_texture(glow::TEXTURE0);

            let ready = self.make_levels(gl, width, height);

            if ready {
                // The first halving is a plain copy out of the window.
                let first = &self.levels[0];
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, window);
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(first.target));
                gl.blit_framebuffer(
                    left,
                    bottom,
                    left + width,
                    bottom + height,
                    0,
                    0,
                    first.size[0],
                    first.size[1],
                    glow::COLOR_BUFFER_BIT,
                    glow::LINEAR,
                );

                gl.bind_vertex_array(Some(self.vertices));

                for pair in self.levels.windows(2) {
                    self.shrink.run(gl, &pair[0], Some(pair[1].target), [0, 0, pair[1].size[0], pair[1].size[1]]);
                }
                for pair in self.levels.windows(2).rev() {
                    self.grow.run(gl, &pair[1], Some(pair[0].target), [0, 0, pair[0].size[0], pair[0].size[1]]);
                }

                self.grow.run(gl, &self.levels[0], window, area);
                gl.bind_vertex_array(None);
            }

            gl.bind_framebuffer(glow::FRAMEBUFFER, window);
            gl.bind_texture(glow::TEXTURE_2D, None);
            ready && gl.get_error() == glow::NO_ERROR
        }
    }

    /// The smaller copies, at the right sizes for this area.
    unsafe fn make_levels(&mut self, gl: &glow::Context, width: i32, height: i32) -> bool {
        // SAFETY: as in `blur`.
        unsafe {
            for index in 0..LEVELS {
                let size = [(width >> (index + 1)).max(1), (height >> (index + 1)).max(1)];

                if self.levels.len() <= index {
                    let (Ok(texture), Ok(target)) = (gl.create_texture(), gl.create_framebuffer()) else {
                        return false;
                    };
                    self.levels.push(Level { texture, target, size: [0, 0] });
                }

                let level = &mut self.levels[index];

                if level.size == size {
                    continue;
                }

                gl.bind_texture(glow::TEXTURE_2D, Some(level.texture));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    size[0],
                    size[1],
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
                for (name, value) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
                }

                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(level.target));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(level.texture),
                    0,
                );

                if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                    return false;
                }

                level.size = size;
            }
        }

        true
    }
}

impl Pass {
    unsafe fn new(gl: &glow::Context, head: &str, fragment: &str) -> Result<Self, String> {
        // SAFETY: as in `Gpu::new`.
        unsafe {
            let program = gl.create_program()?;
            let mut shaders = Vec::new();

            for (kind, text) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, fragment)] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, &format!("{head}{text}"));
                gl.compile_shader(shader);

                if !gl.get_shader_compile_status(shader) {
                    return Err(gl.get_shader_info_log(shader));
                }

                gl.attach_shader(program, shader);
                shaders.push(shader);
            }

            gl.link_program(program);

            for shader in shaders {
                gl.detach_shader(program, shader);
                gl.delete_shader(shader);
            }

            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }

            Ok(Self { program, half_pixel: gl.get_uniform_location(program, "half_pixel") })
        }
    }

    /// Draw `from` into `area` of `to`.
    unsafe fn run(&self, gl: &glow::Context, from: &Level, to: Option<glow::Framebuffer>, area: [i32; 4]) {
        // SAFETY: as in `Gpu::blur`.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, to);
            gl.viewport(area[0], area[1], area[2], area[3]);
            gl.use_program(Some(self.program));
            gl.uniform_2_f32(self.half_pixel.as_ref(), 0.5 / from.size[0] as f32, 0.5 / from.size[1] as f32);
            gl.bind_texture(glow::TEXTURE_2D, Some(from.texture));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }
}
