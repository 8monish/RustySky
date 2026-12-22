//! The Sky style: a glass bar at the bottom of the screen that collapses into a
//! blob with a caption while the agent works.
//!
//! Layout and paint only. Input, animation clocks and presentation stay with the
//! shared HUD worker, so Sky inherits its Stop, review and capture guarantees.

use cosmic_text::{Align, Color, FontSystem, Weight};
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    RadialGradient, Shader, SpreadMode, Transform,
};

use super::*;
use crate::i18n::{I18nCatalog, MsgKey};
use render::{
    Renderer, draw_buffer, fill, line_height, measure_text, raster, rounded, stroke, wrap_text,
};

const WHITE: Color = Color::rgb(255, 255, 255);
const NIGHT: Color = Color::rgb(16, 24, 40);
const STOP: Color = Color::rgb(24, 26, 32);
const RED: Color = Color::rgb(255, 86, 74);

const BAR_WIDTH: u32 = 360;
const BAR_HEIGHT: u32 = 52;
const CAPTION_HEIGHT: u32 = 44;
const BLOB: u32 = 76;
/// Distance between the bar and the bottom of the work area.
const LIFT: u32 = 28;
/// Text is laid out on a 14 px base; Sky labels are 17 px and captions 15 px.
const LABEL: f32 = 17. / 14.;
const CAPTION: f32 = 15. / 14.;

/// The chat above the bar.
const CHAT_WIDTH: u32 = 440;
const CHAT_PAD_X: u32 = 18;
const CHAT_PAD_Y: u32 = 12;
const CHAT_GAP: u32 = 10;
/// How far a request and its answer lean to their own side.
const CHAT_INDENT: u32 = 44;
const CHAT_RADIUS: u32 = 20;
const CHAT_WEIGHT: Weight = Weight::MEDIUM;

#[derive(Debug, Clone)]
pub(in crate::overlay) struct Bubble {
    rect: Rect,
    text: std::sync::Arc<str>,
    wrap: u32,
    tone: Glass,
}

/// A review card and the text field need the operator's full attention.
pub(in crate::overlay) fn has_chat(state: &PillState) -> bool {
    matches!(
        state,
        PillState::Ready | PillState::Listening | PillState::Running | PillState::Paused
    )
}

/// Extra geometry in bitmap coordinates. Stop, Resume and the text field use the
/// shared `PillLayout` fields, so the existing hit testing covers them.
#[derive(Debug, Clone)]
pub(in crate::overlay) struct Sky {
    pub capsule: Rect,
    pub blob: Option<Rect>,
    pub mic: Option<Rect>,
    /// Bubbles above the bar, from top to bottom.
    pub chat: Vec<Bubble>,
    /// Seconds on the HUD clock, used only by the idle motion of the marks.
    pub clock: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::overlay) enum SkyHit {
    Mic,
    Body,
}

fn caption(state: &PillState, phase: Option<HudPhase>, notice: Option<MsgKey>) -> MsgKey {
    use MsgKey::*;
    if let Some(notice) = notice {
        return notice;
    }
    match (state, phase) {
        (PillState::Ready | PillState::Terminated | PillState::Editing, _) => SkyPlaceholder,
        (PillState::Listening, _) => SkyTalkOrType,
        (PillState::Paused, _) => StatusPausedShort,
        (PillState::Reviewing(_), _) => StatusEditing,
        (PillState::Running, phase) => match phase {
            Some(HudPhase::Thinking) => PhaseThinking,
            Some(HudPhase::Locating) => PhaseLocating,
            Some(HudPhase::Moving) => PhaseMoving,
            Some(HudPhase::Clicking) => PhaseClicking,
            Some(HudPhase::Dragging) => PhaseDragging,
            Some(HudPhase::Scrolling) => PhaseScrolling,
            Some(HudPhase::Typing) => PhaseTyping,
            Some(HudPhase::Checking) => PhaseChecking,
            None => StatusRunning,
        },
    }
}

/// Every phase shares one width, so the Stop button never moves under the pointer.
const CAPTIONS: [MsgKey; 9] = [
    MsgKey::StatusRunning,
    MsgKey::PhaseThinking,
    MsgKey::PhaseLocating,
    MsgKey::PhaseMoving,
    MsgKey::PhaseClicking,
    MsgKey::PhaseDragging,
    MsgKey::PhaseScrolling,
    MsgKey::PhaseTyping,
    MsgKey::PhaseChecking,
];

impl PillLayout {
    /// Fill a blank layout for one untrusted state.
    pub(in crate::overlay) fn sky(&mut self, state: &PillState, fonts: &mut FontSystem) {
        let s = self.scale;
        let px = |n: u32| (s * n as f32).round() as u32;
        let c = I18nCatalog::new(self.locale);
        let rect = |x: u32, y: u32, width: u32, height: u32| Rect {
            x: x as i32,
            y: y as i32,
            width,
            height,
        };
        let limit = self.host.width.saturating_sub(px(16)).max(px(120));
        // Round controls sit concentric with the capsule's trailing end.
        let round = |right: u32, top: u32, height: u32, size: u32| {
            rect(right - size, top + (height - size) / 2, size, size)
        };
        if *state == PillState::Running {
            let mut width = |key| measure_text(fonts, c.text(key), None, s * CAPTION, SEMI).0;
            let text = match self.notice {
                Some(key) => width(key),
                None => CAPTIONS.into_iter().map(width).max().unwrap_or(0),
            };
            let stop = px(32);
            let w = (px(18) + text + px(12) + stop + px(6))
                .max(px(BLOB))
                .min(limit);
            let top = px(BLOB + 8);
            let h = px(CAPTION_HEIGHT);
            self.bounds = rect(0, 0, w, top + h);
            self.status = rect(px(18), top, w - px(18 + 12 + 6) - stop, h);
            self.stop = Some(round(w - px(6), top, h, stop));
            self.sky = Some(Sky {
                capsule: rect(0, top, w, h),
                blob: Some(rect((w - px(BLOB)) / 2, 0, px(BLOB), px(BLOB))),
                mic: None,
                chat: vec![],
                clock: 0.,
            });
            return;
        }
        let h = px(BAR_HEIGHT);
        let button = px(36);
        let edge = px(8);
        let mut w = px(BAR_WIDTH);
        if *state == PillState::Paused {
            // A pause explanation is longer than the resting label.
            let key = caption(state, None, self.notice);
            let text = measure_text(fonts, c.text(key), None, s * CAPTION, SEMI).0;
            w = w.max(px(22) + text + px(12) + 2 * button + px(6) + edge);
        }
        let w = w.min(limit);
        let trailing = round(w - edge, 0, h, button);
        let mut text_end = trailing.x as u32 - px(10);
        let mut mic = None;
        match state {
            PillState::Listening => {
                self.stop = Some(trailing);
                text_end -= px(40);
            }
            PillState::Paused => {
                self.stop = Some(trailing);
                let resume = round(trailing.x as u32 - px(6), 0, h, button);
                text_end = resume.x as u32 - px(10);
                self.resume = Some(resume);
            }
            _ => mic = Some(trailing),
        }
        self.bounds = rect(0, 0, w, h);
        self.status = rect(px(22), 0, text_end.saturating_sub(px(22)), h);
        if *state == PillState::Editing {
            self.editor = Some(rect(px(22), px(8), self.status.width, h - 2 * px(8)));
        }
        self.sky = Some(Sky {
            capsule: rect(0, 0, w, h),
            blob: None,
            mic,
            chat: vec![],
            clock: 0.,
        });
    }

    /// An edit that interrupts work keeps Stop where the microphone would be.
    pub(in crate::overlay) fn sky_follow_up(&mut self) {
        if let Some(sky) = &mut self.sky
            && let Some(mic) = sky.mic.take()
        {
            self.stop = Some(mic);
        }
    }

    /// Put the current exchange above the bar: the request on the right, the
    /// answer on the left. The bar itself keeps its place on screen.
    pub(in crate::overlay) fn sky_chat(&mut self, chat: &Chat, fonts: &mut FontSystem) {
        let s = self.scale;
        let px = |n: u32| (s * n as f32).round() as u32;
        let limit = self.host.width.saturating_sub(px(16)).max(px(120));
        let Some(sky) = &mut self.sky else {
            return;
        };
        let (pad_x, pad_y, gap) = (px(CHAT_PAD_X), px(CHAT_PAD_Y), px(CHAT_GAP));
        let widest = px(CHAT_WIDTH).min(limit);
        let line = line_height(s * CAPTION);
        // Never past the top of the screen. The newest words get their room first.
        let mut room = self
            .host
            .height
            .saturating_sub(self.bounds.height + px(LIFT + 16));
        let mut bubbles = vec![];
        for (text, tone) in [
            (&chat.problem, Glass::Alert),
            (&chat.said, Glass::Dark),
            (&chat.asked, Glass::Voice),
        ] {
            let Some(text) = text else {
                continue;
            };
            let indent = px(CHAT_INDENT).min(widest / 8);
            let wrap = widest.saturating_sub(2 * pad_x + indent).max(1);
            let (w, h) = measure_text(fonts, text, Some(wrap), s * CAPTION, CHAT_WEIGHT);
            // Whole lines only.
            let h = h.min(room.saturating_sub(2 * pad_y + gap) / line * line);
            if h == 0 {
                break;
            }
            room -= h + 2 * pad_y + gap;
            bubbles.push(Bubble {
                rect: Rect {
                    x: 0,
                    y: 0,
                    width: w.min(wrap) + 2 * pad_x,
                    height: h + 2 * pad_y,
                },
                text: text.clone(),
                wrap,
                tone,
            });
        }
        let Some(inner) = bubbles.iter().map(|b| b.rect.width).max() else {
            return;
        };
        bubbles.reverse();
        let sided = bubbles.len() > 1;
        let column = if sided {
            (inner + px(CHAT_INDENT)).min(widest).max(inner)
        } else {
            inner
        };
        let width = self.bounds.width.max(column);
        let left = ((width - column) / 2) as i32;
        let mut top = 0;
        for bubble in &mut bubbles {
            let free = (column - bubble.rect.width) as i32;
            bubble.rect.x = left
                + match bubble.tone {
                    _ if !sided => free / 2,
                    Glass::Voice => free,
                    _ => 0,
                };
            bubble.rect.y = top;
            top += (bubble.rect.height + gap) as i32;
        }
        let shift = (((width - self.bounds.width) / 2) as i32, top);
        for part in [
            Some(&mut self.status),
            self.stop.as_mut(),
            self.resume.as_mut(),
            self.editor.as_mut(),
            Some(&mut sky.capsule),
            sky.blob.as_mut(),
            sky.mic.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            part.x += shift.0;
            part.y += shift.1;
        }
        sky.chat = bubbles;
        self.bounds.width = width;
        self.bounds.height += shift.1 as u32;
        (self.bounds.x, self.bounds.y) = self.sky_origin();
    }

    pub(in crate::overlay) fn sky_origin(&self) -> (i32, i32) {
        let dx = self.host.width.saturating_sub(self.bounds.width);
        let dy = self.host.height.saturating_sub(self.bounds.height);
        let lift = (LIFT as f32 * self.scale).round() as u32;
        (
            self.host.x.saturating_add_unsigned(dx / 2),
            self.host.y.saturating_add_unsigned(dy.saturating_sub(lift)),
        )
    }

    /// The silhouette that casts a shadow, in desktop pixels.
    pub(in crate::overlay) fn silhouette(&self) -> (Rect, u32) {
        match &self.sky {
            Some(sky) => (
                Rect {
                    x: self.bounds.x.saturating_add(sky.capsule.x),
                    y: self.bounds.y.saturating_add(sky.capsule.y),
                    ..sky.capsule
                },
                sky.capsule.height / 2,
            ),
            None => (self.bounds, self.radius()),
        }
    }

    /// Only the painted capsule and blob take a click, never the gap between them.
    pub(in crate::overlay) fn sky_contains(&self, x: i32, y: i32) -> Option<bool> {
        let sky = self.sky.as_ref()?;
        let inside = |rect: Rect| {
            InputShape {
                rect,
                radius_px: rect.height / 2,
            }
            .contains(x, y)
        };
        let radius_px = (CHAT_RADIUS as f32 * self.scale).round() as u32;
        let chat = sky.chat.iter().any(|bubble| {
            InputShape {
                rect: bubble.rect,
                radius_px,
            }
            .contains(x, y)
        });
        Some(chat || inside(sky.capsule) || sky.blob.is_some_and(inside))
    }

    pub(in crate::overlay) fn sky_hit(&self, (x, y): (i32, i32)) -> Option<SkyHit> {
        let sky = self.sky.as_ref()?;
        if !self.contains(x, y) {
            return None;
        }
        Some(if sky.mic.is_some_and(|r| r.contains(x, y)) {
            SkyHit::Mic
        } else {
            SkyHit::Body
        })
    }
}

const SEMI: Weight = Weight::SEMIBOLD;

fn stop_at(at: f32, (r, g, b, a): (u8, u8, u8, u8)) -> GradientStop {
    GradientStop::new(at, tiny_skia::Color::from_rgba8(r, g, b, a))
}

fn shade(pixels: &mut Pixmap, path: &Path, shader: Option<Shader<'_>>) {
    let Some(shader) = shader else {
        return;
    };
    let paint = Paint {
        shader,
        anti_alias: true,
        ..Default::default()
    };
    pixels.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn linear<'a>(from: (f32, f32), to: (f32, f32), stops: Vec<GradientStop>) -> Option<Shader<'a>> {
    LinearGradient::new(
        Point::from_xy(from.0, from.1),
        Point::from_xy(to.0, to.1),
        stops,
        SpreadMode::Pad,
        Transform::identity(),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Glass {
    /// Waiting: neutral slate glass.
    Rest,
    /// The microphone is live.
    Voice,
    /// The caption under the blob, and what the assistant says.
    Dark,
    /// Why a job stopped.
    Alert,
}

fn glass(pixels: &mut Pixmap, b: Rect, s: f32, tone: Glass) {
    pane(pixels, b, b.height as f32 / 2., s, tone);
}

fn pane(pixels: &mut Pixmap, b: Rect, r: f32, s: f32, tone: Glass) {
    let Some(outer) = rounded(b, r) else {
        return;
    };
    let (x, y) = (b.x as f32, b.y as f32);
    let (right, bottom) = (x + b.width as f32, y + b.height as f32);
    // Layered windows cannot sample what is behind them, so the tint is dense
    // enough to keep white text readable on a white document.
    let body = match tone {
        Glass::Rest => linear(
            (x, y),
            (right, bottom),
            vec![
                stop_at(0., (104, 133, 146, 226)),
                stop_at(0.55, (82, 107, 122, 226)),
                stop_at(1., (92, 118, 138, 226)),
            ],
        ),
        Glass::Voice => linear(
            (x, y),
            (right, y),
            vec![
                stop_at(0., (46, 124, 246, 240)),
                stop_at(0.55, (92, 104, 246, 240)),
                stop_at(1., (146, 92, 246, 240)),
            ],
        ),
        Glass::Dark => linear(
            (x, y),
            (x, bottom),
            vec![
                stop_at(0., (44, 48, 58, 240)),
                stop_at(1., (24, 27, 34, 240)),
            ],
        ),
        Glass::Alert => linear(
            (x, y),
            (x, bottom),
            vec![
                stop_at(0., (150, 48, 48, 240)),
                stop_at(1., (112, 30, 36, 240)),
            ],
        ),
    };
    shade(pixels, &outer, body);
    let sheen = if matches!(tone, Glass::Dark | Glass::Alert) {
        26
    } else {
        58
    };
    shade(
        pixels,
        &outer,
        linear(
            (x, y),
            (x, bottom),
            vec![
                stop_at(0., (255, 255, 255, sheen)),
                stop_at(0.5, (255, 255, 255, 0)),
                stop_at(1., (255, 255, 255, sheen / 3)),
            ],
        ),
    );
    // The light rim, brighter where the light falls.
    let line = (1.25 * s).max(1.);
    let half = (line / 2.).ceil() as i32;
    let edge = Rect {
        x: b.x + half,
        y: b.y + half,
        width: b.width.saturating_sub(2 * half as u32),
        height: b.height.saturating_sub(2 * half as u32),
    };
    if let Some(path) = rounded(edge, r - half as f32) {
        let top = if tone == Glass::Dark { 70 } else { 190 };
        let shader = linear(
            (x, y),
            (x, bottom),
            vec![
                stop_at(0., (255, 255, 255, top)),
                stop_at(0.55, (255, 255, 255, top / 4)),
                stop_at(1., (255, 255, 255, top / 2)),
            ],
        );
        if let Some(shader) = shader {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Default::default()
            };
            pixels.stroke_path(
                &path,
                &paint,
                &tiny_skia::Stroke {
                    width: line,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }
}

/// A soft six-lobed cloud. `turn` rotates it, in radians.
fn cloud(cx: f32, cy: f32, radius: f32, turn: f32) -> Option<Path> {
    const STEPS: usize = 144;
    let mut path = PathBuilder::new();
    for i in 0..STEPS {
        let a = i as f32 / STEPS as f32 * std::f32::consts::TAU;
        // Full lobes with narrow, softened dents between them.
        let r = radius * (0.84 + 0.16 * ((3. * a).cos().powi(2) + 0.02).powf(0.3));
        let (x, y) = (cx + r * (a + turn).cos(), cy + r * (a + turn).sin());
        if i == 0 {
            path.move_to(x, y);
        } else {
            path.line_to(x, y);
        }
    }
    path.close();
    path.finish()
}

/// The RustySky mark: the cloud with a pointer resting on it.
fn blob(pixels: &mut Pixmap, (cx, cy): (f32, f32), radius: f32, turn: f32) {
    let Some(path) = cloud(cx, cy, radius, turn) else {
        return;
    };
    shade(
        pixels,
        &path,
        linear(
            (cx - 0.6 * radius, cy - radius),
            (cx + 0.6 * radius, cy + radius),
            vec![
                stop_at(0., (232, 244, 255, 255)),
                stop_at(0.5, (168, 208, 255, 255)),
                stop_at(1., (104, 160, 250, 255)),
            ],
        ),
    );
    let glow = Point::from_xy(cx - 0.3 * radius, cy - 0.4 * radius);
    shade(
        pixels,
        &path,
        RadialGradient::new(
            glow,
            0.,
            glow,
            0.95 * radius,
            vec![
                stop_at(0., (255, 255, 255, 190)),
                stop_at(1., (255, 255, 255, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ),
    );
    stroke(
        pixels,
        &path,
        Color::rgba(255, 255, 255, 150),
        (0.03 * radius).max(0.75),
    );
    // A pointer aimed up and left, with rounded corners from the stroke.
    let at = |x: f32, y: f32| (cx + x * radius, cy + y * radius);
    let mut pointer = PathBuilder::new();
    let (x, y) = at(-0.30, -0.32);
    pointer.move_to(x, y);
    for (x, y) in [at(0.40, -0.06), at(0.08, 0.08), at(-0.06, 0.40)] {
        pointer.line_to(x, y);
    }
    pointer.close();
    if let Some(pointer) = pointer.finish() {
        fill(pixels, &pointer, NIGHT);
        stroke(pixels, &pointer, NIGHT, 0.12 * radius);
    }
}

/// The application mark on a transparent square, for icons.
pub fn logo(size: u32) -> Option<Pixmap> {
    let mut pixels = Pixmap::new(size, size)?;
    let half = size as f32 / 2.;
    blob(&mut pixels, (half, half), 0.96 * half, 0.);
    Some(pixels)
}

fn center(b: Rect) -> (f32, f32) {
    (
        b.x as f32 + b.width as f32 / 2.,
        b.y as f32 + b.height as f32 / 2.,
    )
}

fn line(pixels: &mut Pixmap, a: (f32, f32), b: (f32, f32), color: Color, width: f32) {
    let mut path = PathBuilder::new();
    path.move_to(a.0, a.1);
    // A zero-length segment has no direction for the round caps.
    path.line_to(b.0, b.1.max(a.1 + 0.01));
    if let Some(path) = path.finish() {
        stroke(pixels, &path, color, width);
    }
}

fn microphone(pixels: &mut Pixmap, b: Rect, s: f32) {
    let (x, y) = center(b);
    line(pixels, (x, y - 5. * s), (x, y - 0.5 * s), WHITE, 6. * s);
    let mut cradle = PathBuilder::new();
    cradle.move_to(x - 6. * s, y - 0.5 * s);
    cradle.cubic_to(
        x - 6. * s,
        y + 7.5 * s,
        x + 6. * s,
        y + 7.5 * s,
        x + 6. * s,
        y - 0.5 * s,
    );
    if let Some(path) = cradle.finish() {
        stroke(pixels, &path, WHITE, 1.7 * s);
    }
    line(pixels, (x, y + 5.7 * s), (x, y + 8.8 * s), WHITE, 1.7 * s);
}

fn disc(pixels: &mut Pixmap, b: Rect) {
    let (x, y) = center(b);
    if let Some(path) = PathBuilder::from_circle(x, y, b.width as f32 / 2.) {
        fill(pixels, &path, WHITE);
    }
}

fn stop_button(pixels: &mut Pixmap, b: Rect) {
    disc(pixels, b);
    let side = (b.width as f32 * 0.34).round() as u32;
    let square = Rect {
        x: b.x + ((b.width - side) / 2) as i32,
        y: b.y + ((b.height - side) / 2) as i32,
        width: side,
        height: side,
    };
    if let Some(path) = rounded(square, side as f32 * 0.28) {
        fill(pixels, &path, STOP);
    }
}

fn play_button(pixels: &mut Pixmap, b: Rect, s: f32) {
    disc(pixels, b);
    let (x, y) = center(b);
    let mut path = PathBuilder::new();
    path.move_to(x - 3.5 * s, y - 5.5 * s);
    path.line_to(x + 6. * s, y);
    path.line_to(x - 3.5 * s, y + 5.5 * s);
    path.close();
    if let Some(path) = path.finish() {
        fill(pixels, &path, STOP);
        stroke(pixels, &path, STOP, 1.5 * s);
    }
}

/// Four dots that rise while words are arriving.
fn voice(pixels: &mut Pixmap, right: f32, y: f32, s: f32, clock: f32, speaking: bool) {
    for i in 0..4 {
        let wave = (clock * 7. - i as f32 * 0.9).sin() * 0.5 + 0.5;
        let lift = if speaking { 6.5 * wave } else { 0.8 * wave } * s;
        let x = right - (3 - i) as f32 * 7.5 * s;
        line(pixels, (x, y - lift), (x, y + lift), WHITE, 3.6 * s);
    }
}

impl Renderer {
    pub(in crate::overlay) fn sky(
        &mut self,
        state: &PillState,
        layout: &PillLayout,
        sky: &Sky,
        text: &str,
        phase: Option<HudPhase>,
    ) -> ResultOf<Pixmap> {
        let s = layout.scale;
        let c = I18nCatalog::new(layout.locale);
        let mut p = raster(layout.bounds)?;
        let tone = match state {
            PillState::Listening => Glass::Voice,
            PillState::Running => Glass::Dark,
            _ => Glass::Rest,
        };
        glass(&mut p, sky.capsule, s, tone);
        for bubble in &sky.chat {
            let b = bubble.rect;
            let radius = (CHAT_RADIUS as f32 * s).min(b.height as f32 / 2.);
            pane(&mut p, b, radius, s, bubble.tone);
            let px = |n: u32| (s * n as f32).round() as u32;
            let inner = Rect {
                x: b.x + px(CHAT_PAD_X) as i32,
                y: b.y + px(CHAT_PAD_Y) as i32,
                width: b.width.saturating_sub(2 * px(CHAT_PAD_X)),
                height: b.height.saturating_sub(2 * px(CHAT_PAD_Y)),
            };
            let mut buffer = wrap_text(
                &mut self.fonts,
                &bubble.text,
                Some(bubble.wrap),
                s * CAPTION,
                CHAT_WEIGHT,
            );
            draw_buffer(
                (&mut self.fonts, &mut self.cache),
                &mut p,
                inner,
                WHITE,
                &mut buffer,
            );
        }
        if let Some(b) = sky.blob {
            // One slow turn a minute, with a gentle breath.
            let breath = 1. + 0.025 * (sky.clock * 2.4).sin();
            let radius = b.width as f32 / 2. * 0.94 * breath;
            blob(&mut p, center(b), radius, sky.clock * 0.105);
        }
        let mut label = layout.status;
        if let Some(mark) = &layout.recording {
            label = self.sky_recording(&mut p, label, mark, s);
        }
        if let Some(field) = layout.editor {
            if text.is_empty() {
                // Clear of the caret, which sits at the start of an empty field.
                let hint = Rect {
                    x: field.x + (4. * s) as i32,
                    ..field
                };
                self.text(
                    &mut p,
                    hint,
                    c.text(MsgKey::SkyPlaceholder),
                    Color::rgba(255, 255, 255, 205),
                    (14. * LABEL * s, SEMI, Align::Left),
                    false,
                );
            }
            self.editor(&mut p, field, text, "", s * LABEL);
        } else {
            let words = if *state == PillState::Listening && !text.is_empty() {
                text
            } else {
                c.text(caption(state, phase, layout.notice))
            };
            let size = if matches!(state, PillState::Running | PillState::Paused) {
                CAPTION
            } else {
                LABEL
            };
            self.text(
                &mut p,
                label,
                words,
                WHITE,
                (14. * size * s, SEMI, Align::Left),
                *state == PillState::Listening && !text.is_empty(),
            );
        }
        if let Some(b) = sky.mic {
            microphone(&mut p, b, s);
        }
        if let Some(b) = layout.stop {
            if *state == PillState::Listening {
                let (_, y) = center(b);
                voice(
                    &mut p,
                    b.x as f32 - 15. * s,
                    y,
                    s,
                    sky.clock,
                    !text.is_empty(),
                );
            }
            stop_button(&mut p, b);
        }
        if let Some(b) = layout.resume {
            play_button(&mut p, b, s);
        }
        Ok(p)
    }

    /// Draw the red dot and elapsed time at the end of the label.
    fn sky_recording(
        &mut self,
        p: &mut Pixmap,
        mut label: Rect,
        mark: &layout::RecordingMark,
        s: f32,
    ) -> Rect {
        let width = ((68. * s).round() as u32).min(label.width);
        label.width -= width;
        let (x, y) = (
            label.x as f32 + label.width as f32 + 7. * s,
            label.y as f32 + label.height as f32 / 2.,
        );
        if let Some(dot) = PathBuilder::from_circle(x, y, 3.5 * s) {
            fill(p, &dot, if mark.paused { WHITE } else { RED });
        }
        let time = Rect {
            x: (x + 8. * s) as i32,
            width: width.saturating_sub((15. * s) as u32),
            ..label
        };
        self.text(
            p,
            time,
            &mark.elapsed,
            WHITE,
            (12. * s, Weight::MEDIUM, Align::Left),
            false,
        );
        label
    }
}

/// The small mark that travels with the agent's pointer on the click-through
/// canvas. Returns its bounds in canvas pixels.
pub(in crate::overlay) fn companion_mark(
    pixels: &mut Pixmap,
    (x, y): (f32, f32),
    s: f32,
) -> Option<Rect> {
    let radius = 15. * s;
    // Beside the pointer, so it never covers what is being clicked.
    let at = (x + 26. * s, y + 28. * s);
    let pad = radius + 2.;
    let area = layout::intersection(
        Rect {
            x: (at.0 - pad).floor() as i32,
            y: (at.1 - pad).floor() as i32,
            width: (2. * pad).ceil() as u32 + 1,
            height: (2. * pad).ceil() as u32 + 1,
        },
        Rect {
            x: 0,
            y: 0,
            width: pixels.width(),
            height: pixels.height(),
        },
    )?;
    blob(pixels, at, radius, 0.);
    Some(area)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HudStyle;
    use crate::i18n::Locale;

    const HOST: Rect = Rect {
        x: -1920,
        y: 0,
        width: 1920,
        height: 1040,
    };

    fn options(locale: Locale, scale: f32) -> HudOptions {
        HudOptions {
            style: HudStyle::Sky,
            scale: Some(scale),
            locale,
            ..Default::default()
        }
    }

    fn layout(state: PillState, locale: Locale, scale: f32) -> PillLayout {
        let scene = Scene {
            revision: 0,
            bounds: HOST,
            shapes: vec![],
            pill: state,
        };
        PillLayout::with_options(&scene, HOST, options(locale, scale))
    }

    fn inside(outer: Rect, inner: Rect) -> bool {
        layout::intersection(outer, inner) == Some(inner)
    }

    #[test]
    fn controls_stay_inside_the_capsule_and_never_overlap() {
        for locale in Locale::ALL {
            for scale in [0.5, 1., 1.25, 1.5, 3.] {
                for state in [
                    PillState::Ready,
                    PillState::Listening,
                    PillState::Running,
                    PillState::Paused,
                    PillState::Editing,
                    PillState::Terminated,
                ] {
                    let l = layout(state.clone(), locale, scale);
                    let sky = l.sky.as_ref().unwrap();
                    assert!(inside(HOST, l.bounds), "{state:?} {locale:?} {scale}");
                    let controls: Vec<_> = [Some(l.status), l.stop, l.resume, sky.mic]
                        .into_iter()
                        .flatten()
                        .collect();
                    for (i, &a) in controls.iter().enumerate() {
                        assert!(inside(sky.capsule, a), "{state:?} {locale:?} {scale} {a:?}");
                        for &b in &controls[i + 1..] {
                            assert_eq!(layout::intersection(a, b), None);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn stop_is_offered_exactly_while_something_can_be_stopped() {
        for (state, stop, mic) in [
            (PillState::Ready, false, true),
            (PillState::Terminated, false, true),
            (PillState::Editing, false, true),
            (PillState::Listening, true, false),
            (PillState::Running, true, false),
            (PillState::Paused, true, false),
        ] {
            let l = layout(state.clone(), Locale::En, 1.);
            assert_eq!(l.stop.is_some(), stop, "{state:?}");
            assert_eq!(l.sky.unwrap().mic.is_some(), mic, "{state:?}");
        }
        let mut follow_up = layout(PillState::Editing, Locale::En, 1.);
        follow_up.sky_follow_up();
        let b = follow_up.stop.unwrap();
        assert_eq!(
            follow_up.hit_test(
                &PillState::Editing,
                b.x + 4,
                b.y + b.height as i32 / 2,
                Instant::now(),
                crate::desktop::InputSource::Physical,
            ),
            Some(OverlayEvent::StopClicked)
        );
    }

    #[test]
    fn the_gap_beside_the_blob_passes_clicks_through() {
        let l = layout(PillState::Running, Locale::En, 1.);
        let sky = l.sky.as_ref().unwrap();
        let blob = sky.blob.unwrap();
        assert!(!l.contains(1, 1));
        assert!(l.contains(
            blob.x + blob.width as i32 / 2,
            blob.y + blob.height as i32 / 2
        ));
        assert_eq!(l.sky_hit((1, 1)), None);
        let mut renderer = Renderer::new();
        let image = renderer
            .pill(&PillState::Running, &l, "", Some(HudPhase::Thinking))
            .unwrap();
        // Windows routes clicks by alpha, so the gap must be fully clear.
        assert_eq!(image.pixel(1, 1).unwrap().alpha(), 0);
    }

    #[test]
    fn the_bar_rests_centered_above_the_taskbar_in_every_state() {
        for state in [PillState::Ready, PillState::Listening, PillState::Running] {
            let b = layout(state, Locale::En, 1.).bounds;
            assert!((b.x + b.width as i32 / 2 - (HOST.x + 960)).abs() <= 1);
            assert_eq!(b.y + b.height as i32, HOST.height as i32 - LIFT as i32);
        }
    }

    #[test]
    fn the_logo_is_opaque_in_the_middle_and_clear_in_the_corner() {
        for size in [16, 32, 256] {
            let logo = logo(size).unwrap();
            assert_eq!(logo.pixel(size / 2, size / 2).unwrap().alpha(), 255);
            assert_eq!(logo.pixel(0, 0).unwrap().alpha(), 0);
        }
    }

    fn save(pixels: &Pixmap, path: &std::path::Path) {
        let straight: Vec<u8> = pixels
            .pixels()
            .iter()
            .flat_map(|p| {
                let c = p.demultiply();
                [c.red(), c.green(), c.blue(), c.alpha()]
            })
            .collect();
        image::save_buffer(
            path,
            &straight,
            pixels.width(),
            pixels.height(),
            image::ColorType::Rgba8,
        )
        .unwrap();
    }

    /// Writes every state to RUSTYSKY_SKY_PREVIEW for a visual check.
    #[test]
    #[ignore = "writes preview images"]
    fn preview() {
        let dir = std::path::PathBuf::from(std::env::var_os("RUSTYSKY_SKY_PREVIEW").unwrap());
        let mut renderer = Renderer::new();
        // Every state on a light and on a dark desktop.
        let (column, height) = (900, 1290);
        let mut sheet = Pixmap::new(2 * column, height).unwrap();
        sheet.fill(tiny_skia::Color::from_rgba8(246, 247, 249, 255));
        let mut night = PathBuilder::new();
        night.push_rect(
            tiny_skia::Rect::from_xywh(column as f32, 0., column as f32, height as f32).unwrap(),
        );
        fill(&mut sheet, &night.finish().unwrap(), Color::rgb(38, 52, 84));
        let mut y = 30;
        for (state, text, phase) in [
            (PillState::Ready, "", None),
            (PillState::Editing, "", None),
            (PillState::Editing, "Open my calendar", None),
            (PillState::Listening, "", None),
            (PillState::Listening, "and then move the file", None),
            (PillState::Paused, "", None),
            (PillState::Running, "", Some(HudPhase::Thinking)),
        ] {
            let mut l = layout(state.clone(), Locale::En, 2.);
            l.sky.as_mut().unwrap().clock = 1.3;
            let image = renderer.pill(&state, &l, text, phase).unwrap();
            for x in [0, column] {
                sheet.draw_pixmap(
                    (x + (column - image.width()) / 2) as i32,
                    y,
                    image.as_ref(),
                    &Default::default(),
                    Transform::identity(),
                    None,
                );
            }
            y += image.height() as i32 + 30;
        }
        let mut x = 30;
        for size in [16, 24, 32, 48, 64, 128] {
            let mark = logo(size).unwrap();
            for left in [0, column as i32] {
                sheet.draw_pixmap(
                    left + x,
                    height as i32 - 150,
                    mark.as_ref(),
                    &Default::default(),
                    Transform::identity(),
                    None,
                );
            }
            x += size as i32 + 16;
        }
        save(&sheet, &dir.join("sheet.png"));
        for size in [16, 24, 32, 48, 64, 128, 256] {
            save(&logo(size).unwrap(), &dir.join(format!("logo-{size}.png")));
        }
    }
}
