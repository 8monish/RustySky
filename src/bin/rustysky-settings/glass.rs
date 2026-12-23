//! Glass over a local wallpaper. The HUD uses the same rust-glass lens
//! profile and springs. No desktop capture or extra window is needed.
use super::{BLUE, accent, appearance, colors, ink, silk};
use eframe::egui::{
    self, Align2, Color32, FontId, Frame, Id, Margin, Pos2, Rect, Response, Sense, Shape, Stroke,
    StrokeKind, TextureHandle, Ui, Vec2,
    epaint::{Mesh, Shadow, Vertex},
    pos2, vec2,
};
use rustysky::overlay::rust_glass::{Material, Spring, Tuning};

use super::icons::Icon;

#[derive(Clone)]
struct Art {
    clear: TextureHandle,
    frost: TextureHandle,
}

impl Art {
    fn get(ctx: &egui::Context) -> Self {
        let id = Id::unique("Silk").with(appearance::dark());
        if let Some(art) = ctx.data(|data| data.get_temp::<Self>(id)) {
            return art;
        }
        let [clear, frost] = silk::textures(appearance::dark());
        let art = Self {
            clear: ctx.load_texture("Silk", clear.clone(), egui::TextureOptions::LINEAR),
            frost: ctx.load_texture("Frosted Silk", frost.clone(), egui::TextureOptions::LINEAR),
        };
        ctx.data_mut(|data| data.insert_temp(id, art.clone()));
        art
    }
}

fn viewport(ui: &Ui) -> Rect {
    let bounds = ui.ctx().content_rect();
    let height = bounds.height().max(bounds.width() / 1.5).max(1.);
    Rect::from_center_size(bounds.center(), vec2(height * 1.5, height))
}

pub fn wallpaper(ui: &Ui) {
    let now = ui.input(|i| i.time);
    let tick = ui.ctx().data_mut(|d| {
        let last = d.get_temp_mut_or_default::<f64>(Id::unique("appearance-clock"));
        if (now - *last).abs() < 1. {
            return false;
        }
        *last = now;
        true
    });
    if tick && appearance::refresh() {
        colors(ui.ctx());
        ui.ctx().request_repaint();
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs(1));
    let image = Art::get(ui.ctx());
    ui.painter().image(
        image.clear.id(),
        viewport(ui),
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE,
    );
}

#[derive(Clone, Copy)]
pub enum Surface {
    Sidebar,
    Settings,
    Prompt(bool),
    Message(bool),
    Header,
    Welcome,
}

fn shadow(blur: u8, offset: i8, alpha: u8) -> Shadow {
    Shadow {
        offset: [0, offset],
        blur,
        spread: 0,
        color: Color32::from_black_alpha(alpha),
    }
}

/// Map the sampled background through a rounded bevel. The central region is
/// flat. Only the perimeter needs extra triangles, even on very tall cards.
fn lens(ui: &Ui, rect: Rect, radius: f32, material: Material) -> Shape {
    let tex = Art::get(ui.ctx());
    let canvas = viewport(ui);
    let mut mesh = Mesh::with_texture(tex.frost.id());
    let mut gloss = Mesh::default();
    let center = rect.center();
    let half = rect.size() * 0.5;
    let radius = radius.min(half.min_elem()).max(0.);
    let steps = 9;
    let count = 4 * (steps + 1);
    let depths = [0., 0.8, 1.65, 3.3, 6., 10., 16., radius];
    let dark = appearance::dark();
    let cursor = ui
        .input(|i| i.pointer.hover_pos())
        .unwrap_or(canvas.left_top());
    let light = (cursor - center).normalized();
    for (ring, d) in depths.into_iter().enumerate() {
        let depth = d.min(radius);
        let bend = material.lens(depth) * 1.24;
        for (corner, sign) in [vec2(1., 1.), vec2(-1., 1.), vec2(-1., -1.), vec2(1., -1.)]
            .into_iter()
            .enumerate()
        {
            let origin = center + (half - Vec2::splat(radius)) * sign;
            for step in 0..=steps {
                let angle =
                    (corner as f32 + step as f32 / steps as f32) * std::f32::consts::FRAC_PI_2;
                let normal = Vec2::angled(angle);
                let pos = origin + normal * (radius - depth);
                let uv = ((pos + normal * bend - canvas.min) / canvas.size()).to_pos2();
                // The steep outer bevel catches two narrow reflected light sources.
                let facing = normal.dot(vec2(-0.55, -0.835));
                let specular =
                    0.15 + 0.58 * facing.abs().powi(4) + 0.27 * normal.dot(light).max(0.).powi(6);
                let brightness = match ring {
                    0 => 0.64,
                    1 => 1.,
                    2 => 0.66,
                    3 => 0.83,
                    _ => 1.,
                };
                let base = Color32::from_gray((255. * brightness) as u8);
                let color = if dark {
                    base.gamma_multiply(0.92)
                } else {
                    base
                };
                mesh.vertices.push(Vertex { pos, uv, color });
                let alpha = match ring {
                    0 => 0.12,
                    1 => 0.94,
                    2 => 0.18,
                    3 => 0.03,
                    4 => 0.06,
                    _ => 0.,
                };
                gloss.colored_vertex(
                    pos,
                    Color32::from_white_alpha((255. * alpha * specular) as u8),
                );
            }
        }
        if ring > 0 {
            let offset = (ring as u32 - 1) * count;
            for i in 0..count {
                let a = offset + i;
                let b = offset + (i + 1) % count;
                mesh.add_triangle(a, b, b + count);
                mesh.add_triangle(a, b + count, a + count);
            }
        }
    }
    let start = mesh.vertices.len() as u32 - count;
    let stride = steps + 1;
    mesh.add_triangle(start, start + stride, start + stride * 2);
    mesh.add_triangle(start, start + stride * 2, start + stride * 3);
    gloss.indices.clone_from(&mesh.indices);
    Shape::Vec(vec![Shape::mesh(mesh), Shape::mesh(gloss)])
}

fn surface(ui: &Ui, rect: Rect, kind: Surface) -> Shape {
    if !rect.is_positive() || !ui.is_rect_visible(rect.expand(10.)) {
        return Shape::Noop;
    }
    let dark = appearance::dark();
    let (radius, opacity) = match kind {
        Surface::Sidebar => (26, 96),
        Surface::Settings => (22, 136),
        Surface::Message(true) => (20, 148),
        Surface::Message(false) => (20, 124),
        Surface::Header => (22, 102),
        Surface::Prompt(_) => (26, 155),
        Surface::Welcome => (28, 116),
    };
    let rgb = match (dark, kind) {
        (true, Surface::Message(true)) => [48, 74, 66],
        (false, Surface::Message(true)) => [203, 226, 215],
        (true, _) => [24, 29, 29],
        _ => [249, 250, 246],
    };
    let tint = Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], opacity);
    let heavy = matches!(kind, Surface::Sidebar | Surface::Prompt(_));
    let mut shapes = vec![
        Shape::Rect(
            if heavy {
                shadow(26, 8, 72)
            } else {
                shadow(17, 5, 48)
            }
            .as_shape(rect, radius),
        ),
        lens(
            ui,
            rect,
            radius as f32,
            if heavy {
                Material::THICK
            } else {
                Material::REGULAR
            },
        ),
        Shape::rect_filled(rect.shrink(1.6), radius - 1, tint),
        Shape::rect_stroke(
            rect,
            radius,
            Stroke::new(1.2, Color32::from_white_alpha(if dark { 46 } else { 105 })),
            StrokeKind::Inside,
        ),
    ];
    if matches!(kind, Surface::Prompt(true)) {
        shapes.push(Shape::rect_stroke(
            rect.expand(1.),
            radius + 1,
            Stroke::new(1.4, accent().gamma_multiply(0.54)),
            StrokeKind::Outside,
        ));
    }
    Shape::Vec(shapes)
}

/// Insert the glass behind its content after layout gives us the exact bounds.
pub fn panel<R>(
    ui: &mut Ui,
    kind: Surface,
    margin: Margin,
    body: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let idx = ui.painter().add(Shape::Noop);
    let response = Frame::new().inner_margin(margin).show(ui, body);
    ui.painter()
        .set(idx, surface(ui, response.response.rect, kind));
    response
}

pub fn spring(ui: &Ui, id: Id, target: f32, tuning: Tuning) -> f32 {
    let dt = ui.input(|i| i.stable_dt).clamp(0., 0.05);
    let (value, moving) = ui.ctx().data_mut(|data| {
        let spring = data.get_temp_mut_or_default::<Spring>(id);
        let moving = spring.step(target, tuning, dt);
        (spring.value, moving)
    });
    if moving {
        ui.ctx().request_repaint();
    }
    value
}

#[derive(Clone, Copy, Default)]
struct Motion {
    hover: Spring,
    press: Spring,
    x: Spring,
    y: Spring,
    held: bool,
}

impl Motion {
    /// A tap can start and finish between two frames. Give it the same
    /// compression as a held press, then let the spring overshoot on release.
    fn advance(&mut self, dt: f32, over: bool, down: bool, clicked: bool, pointer: Vec2) -> bool {
        if (down || clicked) && !self.held {
            self.press.set(0.9);
        }
        self.held = down;
        let mut moving = self
            .press
            .step(u8::from(down) as f32, Tuning::new(0.36, 0.39), dt);
        moving |= self
            .hover
            .step(u8::from(over) as f32, Tuning::new(0.32, 0.59), dt);
        let travel = if down {
            vec2(8., 4.)
        } else if over {
            vec2(3., 1.6)
        } else {
            Vec2::ZERO
        };
        let target = travel * pointer;
        moving |= self.x.step(target.x, Tuning::new(0.30, 0.50), dt);
        moving |= self.y.step(target.y, Tuning::new(0.30, 0.50), dt);
        moving
    }

    fn rect(self, r: Rect) -> Rect {
        let lift = self.hover.value;
        let p = self.press.value;
        let delta = vec2(self.x.value, self.y.value + 1.8 * p - 1.5 * lift);
        let stretch = vec2(self.x.value.abs() * 0.55, self.y.value.abs() * 0.28);
        r.translate(delta).expand2(
            stretch + vec2(2.1, 1.6) * lift
                - vec2((r.width() * 0.055).min(7.), r.height() * 0.105) * p,
        )
    }
}

fn motion(ui: &Ui, response: &Response) -> Motion {
    let r = response.rect;
    let over = response.hovered();
    let down = response.is_pointer_button_down_on();
    let clicked = response.clicked();
    let (dt, xy) = ui.input(|i| {
        (
            i.stable_dt.clamp(0.001, 0.04),
            i.pointer.interact_pos().unwrap_or(r.center()),
        )
    });
    let offset = ((xy - r.center()) / (r.size().max(Vec2::splat(1.)) * 0.5))
        .clamp(Vec2::splat(-1.), Vec2::splat(1.));
    let (state, moving) = ui.ctx().data_mut(|data| {
        let m = data.get_temp_mut_or_default::<Motion>(response.id.with("glass-motion"));
        let moving = m.advance(dt, over, down, clicked, offset);
        (*m, moving)
    });
    if moving {
        ui.ctx().request_repaint();
    }
    state
}

pub struct Button<'a> {
    label: &'a str,
    min: Vec2,
    color: Option<Color32>,
    fill: Option<Color32>,
    menu: bool,
    glyph: Option<Icon>,
}

impl<'a> Button<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            min: Vec2::ZERO,
            color: None,
            fill: None,
            menu: false,
            glyph: None,
        }
    }
    pub fn color(mut self, color: Color32) -> Self {
        self.color = Some(color);
        self
    }
}

impl egui::Widget for Button<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let color = self.color.unwrap_or_else(|| {
            if self.fill.is_some() {
                Color32::from_rgb(244, 247, 245)
            } else {
                ink()
            }
        });
        let font = FontId::proportional(14.);
        let mut job = egui::text::LayoutJob::simple_singleline(self.label.to_owned(), font, color);
        if self.menu {
            job.wrap = egui::text::TextWrapping::truncate_at_width((self.min.x - 35.).max(12.));
        }
        let galley = ui.painter().layout_job(job);
        let size = if self.menu || self.glyph.is_some() {
            self.min
        } else {
            (galley.size() + ui.spacing().button_padding * 2.).max(self.min)
        };
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        #[cfg(test)]
        if let Some(icon) = self.glyph {
            ui.ctx().data_mut(|d| {
                d.insert_temp(Id::unique(("icon-hit", icon.label())), rect);
                d.insert_temp(Id::unique(("icon-hit", self.label)), rect);
            });
        }
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), self.label)
        });
        if !ui.is_rect_visible(rect.expand(8.)) {
            return response;
        }
        let m = motion(ui, &response);
        let r = m.rect(rect);
        let hover = m.hover.value.clamp(0., 1.);
        let pressed = m.press.value.clamp(0., 1.);
        let radius = r.height().min(r.width()) * 0.5;
        let painter = ui.painter();
        let dark = appearance::dark();
        let tint = self.fill.unwrap_or_else(|| {
            if dark {
                Color32::from_rgba_unmultiplied(130, 147, 143, 44)
            } else {
                Color32::from_white_alpha(112)
            }
        });
        let quiet = self.glyph.is_some() && self.fill.is_none() && self.min.x <= 32.;
        if !quiet || hover > 0.01 || pressed > 0.01 {
            let painter = &mut painter.clone();
            if quiet {
                painter.multiply_opacity((hover * 0.72 + pressed).min(1.));
            }
            painter.add(
                shadow(
                    (7. + 5. * hover) as u8,
                    (2. + hover - pressed * 2.) as i8,
                    if dark { 55 } else { 29 },
                )
                .as_shape(r, radius),
            );
            painter.rect_filled(r, radius, tint);
            // Move the highlight around the curved rim as the button tilts.
            let mut gloss = Mesh::default();
            let center = r.center();
            let light = vec2(-0.43 + m.x.value * 0.075, -0.9 + m.y.value * 0.08).normalized();
            for (ring, depth) in [0., 1., 2.2, 5., radius].into_iter().enumerate() {
                for n in 0..36 {
                    let a = std::f32::consts::PI
                        * ((n % 18) as f32 / 17. - 0.5 + if n >= 18 { 1. } else { 0. });
                    let normal = Vec2::angled(a);
                    let sign = if n >= 18 { -1. } else { 1. };
                    let pos = center
                        + vec2((r.width() * 0.5 - radius) * sign, 0.)
                        + normal * (radius - depth);
                    let spec = normal.dot(light);
                    let shine = (spec.max(0.).powi(3) + 0.45 * (-spec).max(0.).powi(4))
                        * (1. - 0.65 * pressed);
                    let alpha = match ring {
                        0 => 32. + shine * 105.,
                        1 => 15. + shine * 91.,
                        2 => 12. + shine * 24.,
                        3 => 6. + shine * 17.,
                        _ => 0.,
                    } + hover * 23.;
                    gloss.colored_vertex(pos, Color32::from_white_alpha(alpha as u8));
                    if ring > 0 {
                        let i = 36 * (ring as u32 - 1) + n;
                        let j = 36 * (ring as u32 - 1) + (n + 1) % 36;
                        gloss.add_triangle(i, j, j + 36);
                        gloss.add_triangle(i, j + 36, i + 36);
                    }
                }
            }
            painter.add(Shape::mesh(gloss));
            if pressed > 0. {
                painter.rect_filled(r, radius, Color32::from_black_alpha((42. * pressed) as u8));
            }
        }
        if response.has_focus() && ui.input(|i| i.pointer.interact_pos().is_none()) {
            painter.rect_stroke(
                r.expand(2.),
                radius + 2.,
                Stroke::new(1.4, accent()),
                StrokeKind::Outside,
            );
        }
        let center = r.center();
        if let Some(glyph) = self.glyph {
            let side = (self.min.y * 0.57).clamp(15., 21.) * (1. + hover * 0.09 - pressed * 0.19);
            let color = if glyph == Icon::Close && hover > 0.2 {
                super::danger()
            } else {
                color
            };
            glyph.paint(painter, center, side, color);
            return response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(self.label);
        }
        let mut text = center;
        if self.menu {
            text.x = r.left() + 12. + galley.size().x * 0.5;
            let c = pos2(r.right() - 15., center.y);
            painter.line(
                vec![c + vec2(-4., -2.), c + vec2(0., 2.), c + vec2(4., -2.)],
                Stroke::new(1.4, color),
            );
        }
        painter.galley(
            Align2::CENTER_CENTER.anchor_size(text, galley.size()).min,
            galley,
            color,
        );
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

pub fn button(ui: &mut Ui, label: &str, min: Vec2, prominent: bool) -> Response {
    ui.add(Button {
        min,
        fill: prominent.then_some(BLUE),
        ..Button::new(label)
    })
}
pub fn plain(ui: &mut Ui, label: &str) -> Response {
    ui.add(Button::new(label))
}
pub fn menu(ui: &mut Ui, label: &str, width: f32, body: impl FnOnce(&mut Ui)) -> Response {
    let response = ui.add(Button {
        menu: true,
        min: vec2(width, 32.),
        ..Button::new(label)
    });
    popup(&response, width, body);
    response
}

pub fn popup(response: &Response, width: f32, body: impl FnOnce(&mut Ui)) {
    egui::Popup::menu(response)
        .width(width.max(172.))
        .show(|ui| {
            egui::ScrollArea::vertical().max_height(320.).show(ui, body);
        });
}

pub fn icon(ui: &mut Ui, glyph: Icon) -> Response {
    icon_button(ui, glyph, glyph.label(), Vec2::splat(30.), None)
}

pub fn icon_button(
    ui: &mut Ui,
    glyph: Icon,
    label: &str,
    size: Vec2,
    fill: Option<Color32>,
) -> Response {
    ui.add(Button {
        min: size,
        fill,
        glyph: Some(glyph),
        ..Button::new(label)
    })
}

pub fn theme_button(ui: &mut Ui) {
    let dark = appearance::dark();
    let id = ui.scope_id().with("theme-error");
    let error = ui.ctx().data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let button = if error {
        plain(ui, "Retry save")
    } else if dark {
        icon(ui, Icon::Sun)
    } else {
        icon(ui, Icon::Moon)
    };
    if button.clicked() {
        let failed = appearance::save(!dark).is_err();
        ui.ctx().data_mut(|d| d.insert_temp(id, failed));
        if !failed {
            colors(ui.ctx());
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quick_taps_compress_and_rebound_then_settle() {
        let mut m = Motion::default();
        let r = Rect::from_min_size(Pos2::ZERO, vec2(100., 32.));
        let frame = 1. / 60.;
        m.advance(frame, false, false, false, Vec2::ZERO);
        m.advance(frame, false, false, true, Vec2::ZERO);
        assert!(m.rect(r).height() < 28.);
        let mut peak = 0_f32;
        for _ in 0..120 {
            m.advance(frame, false, false, false, Vec2::ZERO);
            peak = peak.max(m.rect(r).height());
        }
        assert!(peak > 33.);
        assert_eq!(m.rect(r), r);
    }
    #[test]
    fn holding_and_dragging_pulls_the_lens() {
        let mut m = Motion::default();
        for _ in 0..24 {
            m.advance(0.016, true, true, false, vec2(0.92, -0.4));
        }
        assert!(m.x.value > 6.);
        assert!(m.y.value < -1.);
    }
}
