//! CPU adaptation of rust-glass 0.4.0 for the native layered HUD.
//! https://github.com/MasterKPG/rust-glass/tree/92ca11a5902f4804cac4dda4d287b0f44c18914d/crates/rust-glass/src
//! Copyright (c) 2026 Mohammad Amara. MIT, see THIRD_PARTY_LICENSES/rust-glass-MIT.txt.
//!
//! The HUD owns a transparent, premultiplied bitmap and the platform input
//! region. Keep the window and its capture exclusions. Use the scalar springs,
//! material presets and single-shape glass shader without a second winit host
//! or a desktop readback. The bar refracts a local, softly lit color field.
//! Its buttons refract the bar itself.

mod animation;
pub(super) use animation::{Spring, Tuning};
use tiny_skia::{ColorU8, Pixmap};

/// Parameters used by the single rounded shape path of src/material.rs.
#[derive(Clone, Copy)]
pub(super) struct Material {
    refraction: f32,
    depth: f32,
    outer_refraction: f32,
    outer_depth: f32,
    dispersion: f32,
    blur: f32,
    rim: f32,
    rim_width: f32,
    rim_base: f32,
    dark_edge: f32,
    inner_glow: f32,
    inner_shadow: f32,
}

impl Material {
    pub const REGULAR: Self = Self {
        refraction: 17.,
        depth: 13.,
        outer_refraction: 3.,
        outer_depth: 4.,
        dispersion: 0.10,
        blur: 4.2,
        rim: 0.75,
        rim_width: 0.8,
        rim_base: 0.34,
        dark_edge: 0.22,
        inner_glow: 0.16,
        inner_shadow: 0.05,
    };

    pub const THICK: Self = Self {
        refraction: 34.,
        depth: 26.,
        outer_refraction: 4.,
        outer_depth: 5.,
        blur: 11.,
        inner_glow: 0.10,
        ..Self::REGULAR
    };

    pub const LENS: Self = Self {
        refraction: 20.,
        depth: 9.4,
        outer_refraction: 6.,
        outer_depth: 1.6,
        dispersion: 0.17,
        blur: 0.,
        rim: 1.,
        rim_width: 0.75,
        rim_base: 0.06,
        dark_edge: 0.92,
        inner_glow: 0.20,
        inner_shadow: 0.09,
    };

    /// Quarter-circle bevel and opposing outer ring from gpu/glass.wgsl.
    fn lens(self, depth: f32) -> f32 {
        let bevel = |t: f32| 1. - (1. - (1. - t.clamp(0., 1.)).powi(2)).sqrt();
        self.outer_refraction * bevel(depth / self.outer_depth)
            - self.refraction * bevel(depth / self.depth)
    }

    /// Paint once at native scale, with circular corners matching the input
    /// shape. The sampler receives a position and blur radius in points.
    pub fn paint(
        self,
        pixels: &mut Pixmap,
        radius: f32,
        scale: f32,
        opacity: u8,
        sample: impl Fn(f32, f32, f32) -> [f32; 3],
    ) {
        let width = pixels.width() as usize;
        let half_x = width as f32 * 0.5 / scale;
        let half_y = pixels.height() as f32 * 0.5 / scale;
        let half = half_x.min(half_y);
        let r = (radius / scale).min(half);
        let rw = self.rim_width.max(0.9 / scale);
        let body = (half * 0.95).clamp(1., 34.);
        for (row, line) in pixels.pixels_mut().chunks_exact_mut(width).enumerate() {
            let y = (row as f32 + 0.5) / scale - half_y;
            let dy = y.abs() - half_y + r;
            for (col, out) in line.iter_mut().enumerate() {
                let x = (col as f32 + 0.5) / scale - half_x;
                let dx = x.abs() - half_x + r;
                let (depth, nx, ny) = if dx > 0. && dy > 0. {
                    let length = (dx * dx + dy * dy).sqrt();
                    (r - length, dx.copysign(x) / length, dy.copysign(y) / length)
                } else if dx > dy {
                    (r - dx, x.signum(), 0.)
                } else {
                    (r - dy, 0., y.signum())
                };
                let coverage = (depth * scale + 0.5).clamp(0., 1.);
                if coverage == 0. {
                    continue;
                }
                let depth = depth.max(0.);
                let facing = -0.6 * nx - 0.8 * ny;
                let near = facing.max(0.);
                let far = (-facing).max(0.);
                let bend = self.lens(depth);
                let dispersion = self.dispersion * (1. - 1.55 * smooth(far / 0.5));
                let blur = self.blur * (0.45 + 0.55 * smooth(depth / self.depth));
                let at = |k: f32| sample(x + nx * k, y + ny * k, blur);
                let mut rgb = at(bend);
                if (bend * dispersion).abs() > 0.35 {
                    rgb[0] = at(bend * (1. + dispersion))[0];
                    rgb[2] = at(bend * (1. - dispersion))[2];
                }

                // The shade, caustic and directional rim from glass.wgsl.
                if depth < body {
                    let e = (1. - smooth(depth / body)).powi(2);
                    let edge = gauss((depth - 0.18).max(0.) / 0.4_f32.max(0.7 / scale));
                    let shadow = self.inner_shadow * e * near
                        + self.dark_edge * edge * (1. - 0.92 * smooth((far - 0.1) / 0.7));
                    let line = gauss((depth - rw * 0.55) / (rw * 0.68));
                    let soft = (-depth / (rw * 3.2)).exp();
                    let profile = 0.55 * line + 0.225 * soft;
                    let halo =
                        (-depth / 2.).exp() * (self.inner_glow * 2.4).min(0.6) * smooth(far / 0.5);
                    let dir = (1. - 0.9 * self.dark_edge) * near.powf(1.6) + far.powf(1.2);
                    let key = self.rim_base + (1. - self.rim_base) * dir.min(1.);
                    let rim = (self.rim * (key * profile + dir * halo)).clamp(0., 1.);
                    let light = 1. - (1. - rim) * (1. - self.inner_glow * e * far);
                    for c in &mut rgb {
                        *c = *c * (1. - shadow) * (1. - light) + 255. * light;
                    }
                }
                *out = ColorU8::from_rgba(
                    rgb[0] as u8,
                    rgb[1] as u8,
                    rgb[2] as u8,
                    (coverage * opacity as f32).round() as u8,
                )
                .premultiply();
            }
        }
    }
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

pub(super) fn gauss(x: f32) -> f32 {
    (-x * x).exp()
}
