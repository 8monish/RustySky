//! The Sky style: a glass bar at the bottom of the screen that collapses into a
//! blob with a caption while the agent works.
//!
//! Layout and paint only. Input, animation clocks and presentation stay with the
//! shared HUD worker, so Sky inherits its Stop, review and capture guarantees.

pub mod rust_glass;

use std::sync::{Arc, OnceLock};

use cosmic_text::{Align, Color, FontSystem, Weight};
use rust_glass::{Material, Spring, Tuning, gauss};
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Point,
    RadialGradient, Shader, SpreadMode, Transform,
};

use super::*;
use crate::i18n::{I18nCatalog, MsgKey};
use render::{
    Renderer, draw_buffer, fill, line_height, measure_text, raster, rounded, stroke, wrap_text,
};

const WHITE: Color = Color::rgb(255, 255, 255);
const NIGHT: Color = Color::rgb(16, 24, 40);
use crate::config::appearance::dark;
pub(super) fn ink() -> Color {
    if dark() {
        Color::rgb(235, 239, 236)
    } else {
        Color::rgb(28, 35, 34)
    }
}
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
    text: Arc<str>,
    wrap: u32,
    tone: Glass,
    reveal: Spring,
    // Cache only within this layout. Paint chat once while the mark animates.
    image: Arc<OnceLock<Pixmap>>,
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
    pub sessions: Option<Rect>,
    /// Bubbles above the bar, from top to bottom.
    pub chat: Vec<Bubble>,
    /// Seconds on the HUD clock. Offscreen previews default to the settled face.
    clock: f32,
    motion: Motion,
    image: Arc<OnceLock<Pixmap>>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Motion {
    opening: Spring,
    dock: Spring,
    center: Spring,
    intensity: Spring,
    hover: Option<f32>,
    press: Spring,
    contact: f32,
    moving: bool,
}

impl Sky {
    /// Preserve the animation across captures and partial answers. Each role
    /// has one bubble. Growing text should not make a whole sentence pop twice.
    pub(in crate::overlay) fn appear(&mut self, old: Option<&Sky>, changed: bool, now: f32) {
        self.clock = now;
        if let Some(old) = old.filter(|_| !changed) {
            self.motion = old.motion;
            self.clock = old.clock;
        } else {
            self.motion.opening.set(0.);
            // A compact restore can become an active editor in the same frame.
            // Carry the settling lens through that second presentation.
            if self.mic.is_some()
                && let Some(previous) = old
            {
                self.motion.dock = previous.motion.dock;
            }
        }
        self.advance(now);
        let elapsed = old.map_or(0., |sky| (now - sky.clock).max(0.));
        for bubble in &mut self.chat {
            let previous = old.and_then(|sky| {
                sky.chat.iter().find(|b| {
                    bubble.tone == b.tone
                        && (bubble.tone == Glass::Progress
                            || bubble.text.starts_with(b.text.as_ref()))
                })
            });
            bubble.reveal = match previous {
                Some(b) => {
                    let mut reveal = b.reveal;
                    reveal.step(1., Tuning::BOUNCY, elapsed);
                    reveal
                }
                None if bubble.tone == Glass::Alert => Spring::new(1.),
                None => Spring::new(0.),
            };
        }
        self.advance(now);
    }

    /// Track a highlight independently of control geometry. Interrupting its
    /// movement retargets the same spring without moving a Stop hit target.
    pub(in crate::overlay) fn hover(&mut self, point: Option<(i32, i32)>, now: f32) -> bool {
        let b = self.capsule;
        let target = point
            .filter(|&(x, y)| b.contains(x, y))
            .map(|(x, _)| (x - b.x) as f32 / b.width as f32);
        if target == self.motion.hover {
            return false;
        }
        if !self.motion.moving {
            self.clock = now;
        }
        self.motion.hover = target;
        self.motion.moving = true;
        true
    }

    pub(in crate::overlay) fn press(&mut self, x: i32, now: f32) {
        self.motion.contact = x as f32;
        self.motion.press.set(1.);
        self.motion.moving = true;
        self.clock = now;
    }

    pub(in crate::overlay) fn dock(&mut self, now: f32) {
        if self.mic.is_some() {
            self.motion.dock.set(1.);
            self.motion.opening.set(0.);
            self.motion.moving = true;
            self.clock = now;
        }
    }

    pub(in crate::overlay) fn advance(&mut self, now: f32) {
        let dt = (now - self.clock).max(0.);
        self.clock = now;
        let m = &mut self.motion;
        m.moving = m.opening.step(1., Tuning::SMOOTH, dt);
        m.moving |= m.dock.step(0., Tuning::new(0.41, 0.48), dt);
        m.moving |= m.press.step(0., Tuning::new(0.39, 0.39), dt);
        let active = m.hover.is_some();
        if let Some(x) = m.hover {
            m.moving |= m.center.step_within(x, Tuning::PRESS, dt, 0.0005);
        }
        m.moving |= m
            .intensity
            .step(if active { 1. } else { 0. }, Tuning::SNAP, dt);
        for bubble in &mut self.chat {
            m.moving |= bubble.reveal.step(1., Tuning::BOUNCY, dt);
        }
    }

    pub(in crate::overlay) fn transitioning(&self) -> bool {
        self.motion.moving
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::overlay) enum SkyHit {
    Mic,
    Sessions,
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
                sessions: None,
                chat: vec![],
                clock: 0.,
                motion: Motion::default(),
                image: Arc::default(),
            });
            return;
        }
        let h = px(BAR_HEIGHT);
        let button = px(36);
        let edge = px(8);
        let mut w = px(if *state == PillState::Editing {
            640
        } else {
            BAR_WIDTH
        });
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
        let mut sessions = None;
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
            _ => {
                mic = Some(trailing);
                if matches!(state, PillState::Ready | PillState::Editing) && w >= px(170) {
                    let chats = round(trailing.x as u32 - px(4), 0, h, button);
                    text_end = chats.x as u32 - px(10);
                    sessions = Some(chats);
                }
            }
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
            sessions,
            chat: vec![],
            clock: 0.,
            motion: Motion::default(),
            image: Arc::default(),
        });
    }

    /// Grow upwards in whole rows. Stop and the shortcut to Sessions stay on
    /// the bottom edge, even when the caret moves through pages of text.
    pub(in crate::overlay) fn fit_draft(&mut self, renderer: &mut Renderer, text: &str) {
        let (Some(sky), Some(field)) = (&mut self.sky, &mut self.editor) else {
            return;
        };
        let s = self.scale;
        let px = |n: u32| (s * n as f32).round() as u32;
        let line = line_height(s * LABEL);
        let max_rows = ((self.host.height / 2).saturating_sub(px(28)) / line).clamp(1, 10);
        let rows = renderer
            .draft
            .measure(&mut renderer.fonts, text, field.width, s * LABEL)
            .min(max_rows as usize) as u32;
        let height = px(BAR_HEIGHT).max(rows * line + px(28));
        field.height = rows * line;
        field.y = ((height - field.height) / 2) as i32;
        if height == sky.capsule.height {
            return;
        }
        for button in [&mut self.stop, &mut sky.mic, &mut sky.sessions]
            .into_iter()
            .flatten()
        {
            button.y = height.saturating_sub(px(8) + button.height) as i32;
        }
        sky.capsule.height = height;
        self.bounds.height = height;
        self.status.height = height;
        sky.image = Arc::default();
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
            (&chat.progress, Glass::Progress),
            (&chat.said, Glass::Frost),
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
                reveal: Spring::new(1.),
                image: Arc::default(),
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
            sky.sessions.as_mut(),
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
                (sky.capsule.height / 2).min((26. * self.scale).round() as u32),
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
        Some(
            chat || InputShape {
                rect: sky.capsule,
                radius_px: self.silhouette().1,
            }
            .contains(x, y)
                || sky.blob.is_some_and(inside),
        )
    }

    pub(in crate::overlay) fn sky_hit(&self, (x, y): (i32, i32)) -> Option<SkyHit> {
        let sky = self.sky.as_ref()?;
        if !self.contains(x, y) {
            return None;
        }
        Some(if sky.mic.is_some_and(|r| r.contains(x, y)) {
            SkyHit::Mic
        } else if sky.sessions.is_some_and(|r| r.contains(x, y)) {
            SkyHit::Sessions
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
    /// Waiting, with a soft pearlescent rim.
    Rest,
    /// The microphone is live.
    Voice,
    /// A temporary local status while waiting on a model.
    Progress,
    /// The caption under the blob, and what the assistant says.
    Frost,
    /// Why a job stopped.
    Alert,
}

/// A softly lit backdrop in HUD coordinates. Blur the narrow reflections
/// analytically by widening the Gaussian and conserving its area. No screen
/// capture, including when the bar is visible above sensitive windows.
fn pane(pixels: &mut Pixmap, r: f32, s: f32, tone: Glass, material: Material) {
    let (left, right, alpha) = if dark() {
        match tone {
            Glass::Rest => ([47., 55., 54.], [27., 31., 33.], 236),
            Glass::Voice => ([50., 68., 64.], [32., 46., 45.], 238),
            Glass::Progress => ([40., 59., 52.], [31., 43., 42.], 240),
            Glass::Frost => ([46., 48., 48.], [31., 35., 36.], 242),
            Glass::Alert => ([74., 52., 49.], [50., 36., 37.], 244),
        }
    } else {
        match tone {
            Glass::Rest => ([223., 228., 223.], [204., 218., 217.], 224),
            Glass::Voice => ([193., 214., 207.], [204., 221., 220.], 232),
            Glass::Progress => ([210., 224., 212.], [212., 220., 218.], 234),
            Glass::Frost => ([235., 231., 224.], [218., 224., 220.], 236),
            Glass::Alert => ([241., 226., 212.], [234., 216., 215.], 243),
        }
    };
    let width = pixels.width() as f32 / s;
    let height = pixels.height() as f32 / s;
    let reflect = |d: f32, size: f32, blur: f32| {
        let spread = (size * size + blur * blur).sqrt();
        size / spread * gauss(d / spread)
    };
    material.paint(pixels, r, s, alpha, |x, y, blur| {
        let t = (x / width + 0.5).clamp(0., 1.);
        let v = y / height + 0.5;
        let top = reflect(y + height * 0.43 + 0.025 * x, 5., blur);
        let light = reflect(x + 0.7 * y + 0.36 * width, 0.19 * width, blur);
        let blue = reflect(x - y - 0.41 * width, 0.12 * width, blur);
        let luma = 1.03 - 0.07 * v + 0.09 * top + 0.035 * light;
        let peach = reflect(x + 0.4 * y + 0.09 * width, 0.13 * width, blur);
        let mut rgb = [0.; 3];
        for i in 0..3 {
            rgb[i] = (left[i] * (1. - t) + right[i] * t) * luma
                + [-5., 4., 6.][i] * blue
                + [6., 3., -6.][i] * peach
                + 10. * top;
        }
        rgb
    });
}

/// The scrollable quick panel repaints on every hover. Keep its large
/// background inexpensive, with a single gradient and a bright rim.
pub(super) fn panel_glass(pixels: &mut Pixmap, radius_px: u32, s: f32) {
    let rect = Rect {
        x: 0,
        y: 0,
        width: pixels.width(),
        height: pixels.height(),
    };
    if let Some(path) = rounded(rect, radius_px as f32) {
        shade(
            pixels,
            &path,
            linear(
                (0., 0.),
                (rect.width as f32, rect.height as f32),
                if dark() {
                    vec![
                        stop_at(0., (58, 66, 64, 242)),
                        stop_at(0.47, (32, 37, 37, 242)),
                        stop_at(1., (43, 47, 47, 242)),
                    ]
                } else {
                    vec![
                        stop_at(0., (235, 232, 225, 242)),
                        stop_at(0.45, (239, 242, 236, 242)),
                        stop_at(1., (204, 220, 215, 242)),
                    ]
                },
            ),
        );
        stroke(
            pixels,
            &path,
            Color::rgba(255, 255, 255, if dark() { 94 } else { 220 }),
            2. * s,
        );
    }
}

fn reflection(pixels: &mut Pixmap, sky: &Sky, s: f32) {
    let m = sky.motion;
    let entry = m.opening.value.clamp(0., 1.);
    let flash = 4. * entry * (1. - entry);
    let (t, strength) = if m.intensity.value > flash {
        (m.center.value, m.intensity.value)
    } else {
        (entry, flash)
    };
    if strength <= 0. {
        return;
    }
    let b = sky.capsule;
    let radius = (b.height as f32 / 2.).min(26. * s);
    let Some(path) = rounded(b, radius) else {
        return;
    };
    let glow = Point::from_xy(
        b.x as f32 + b.width as f32 * t.clamp(0., 1.),
        b.y as f32 + 0.2 * radius,
    );
    let stops = vec![
        stop_at(0., (230, 249, 255, (65. * strength) as u8)),
        stop_at(0.42, (179, 216, 255, (29. * strength) as u8)),
        stop_at(1., (132, 196, 255, 0)),
    ];
    shade(
        pixels,
        &path,
        RadialGradient::new(
            glow,
            0.,
            glow,
            68. * s,
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        ),
    );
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
                stop_at(0., (222, 230, 236, 255)),
                stop_at(0.5, (157, 186, 206, 255)),
                stop_at(1., (95, 133, 179, 255)),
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

/// Lift the glass under the selected control without scaling its icon.
fn disc(pixels: &mut Pixmap, b: Rect, sky: &Sky, s: f32) -> ResultOf<()> {
    let (cx, cy) = center(b);
    let at = sky.capsule.x as f32 + sky.capsule.width as f32 * sky.motion.center.value;
    let lift = sky.motion.intensity.value * gauss((cx - at) / (18. * s));
    let press = sky.motion.press.value * gauss((cx - sky.motion.contact) / (20. * s));
    let grow = ((3.2 * lift - 4. * press) * s).round() as i32;
    let size = (b.width as i32 + 2 * grow).max(1) as u32;
    let mut layer = raster(Rect {
        width: size,
        height: size,
        ..b
    })?;
    let mic = sky.mic == Some(b);
    let night = dark();
    Material::LENS.paint(&mut layer, size as f32 / 2., s, 255, |x, y, _| {
        let backdrop = pixels
            .pixel((cx + x * s) as u32, (cy + y * s) as u32)
            .unwrap_or(tiny_skia::PremultipliedColorU8::TRANSPARENT)
            .demultiply();
        let tint = if mic {
            [53., 100., 91.]
        } else if night {
            [65., 76., 74.]
        } else {
            [223., 230., 225.]
        };
        let amount = if mic {
            0.85 + 0.10 * lift
        } else {
            0.52 + 0.32 * lift
        };
        let base = [backdrop.red(), backdrop.green(), backdrop.blue()];
        std::array::from_fn(|i| tint[i] * amount + base[i] as f32 * (1. - amount) - y * 0.8)
    });
    pixels.draw_pixmap(
        b.x - grow,
        b.y - grow,
        layer.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    Ok(())
}

fn stop_button(pixels: &mut Pixmap, b: Rect) {
    let side = (b.width as f32 * 0.34).round() as u32;
    let square = Rect {
        x: b.x + ((b.width - side) / 2) as i32,
        y: b.y + ((b.height - side) / 2) as i32,
        width: side,
        height: side,
    };
    if let Some(path) = rounded(square, side as f32 * 0.28) {
        fill(pixels, &path, ink());
    }
}

fn play_button(pixels: &mut Pixmap, b: Rect, s: f32) {
    let (x, y) = center(b);
    let mut path = PathBuilder::new();
    path.move_to(x - 3.5 * s, y - 5.5 * s);
    path.line_to(x + 6. * s, y);
    path.line_to(x - 3.5 * s, y + 5.5 * s);
    path.close();
    if let Some(path) = path.finish() {
        fill(pixels, &path, ink());
        stroke(pixels, &path, ink(), 1.5 * s);
    }
}

/// Four dots that rise while words are arriving.
fn voice(pixels: &mut Pixmap, right: f32, y: f32, s: f32, clock: f32, speaking: bool) {
    for i in 0..4 {
        let wave = (clock * 7. - i as f32 * 0.9).sin() * 0.5 + 0.5;
        let lift = if speaking { 6.5 * wave } else { 0.8 * wave } * s;
        let x = right - (3 - i) as f32 * 7.5 * s;
        line(pixels, (x, y - lift), (x, y + lift), ink(), 3.6 * s);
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
            PillState::Running => Glass::Frost,
            _ => Glass::Rest,
        };
        let capsule = sky.capsule;
        if sky.image.get().is_none() {
            let mut image = raster(capsule)?;
            pane(
                &mut image,
                layout.silhouette().1 as f32,
                s,
                tone,
                Material::REGULAR,
            );
            let _ = sky.image.set(image);
        }
        // Squeeze the glass, never the text, icon positions or input regions.
        // The spring crosses zero, stretching one axis as the other recoils.
        let dock = sky.motion.dock.value;
        let (cx, cy) = center(capsule);
        let x = (16. * s / capsule.width as f32) * dock.max(0.);
        let y = (12. * s / capsule.height as f32) * dock;
        p.draw_pixmap(
            capsule.x,
            capsule.y,
            sky.image.get().unwrap().as_ref(),
            &PixmapPaint {
                quality: tiny_skia::FilterQuality::Bilinear,
                ..Default::default()
            },
            Transform::from_scale(1. - x, 1. - y).post_translate(cx * x, cy * y),
            None,
        );
        reflection(&mut p, sky, s);
        for bubble in &sky.chat {
            let b = bubble.rect;
            if bubble.image.get().is_none() {
                let mut image = raster(b)?;
                pane(
                    &mut image,
                    CHAT_RADIUS as f32 * s,
                    s,
                    bubble.tone,
                    Material::THICK,
                );
                let px = |n: u32| (s * n as f32).round() as u32;
                let inner = Rect {
                    x: px(CHAT_PAD_X) as i32,
                    y: px(CHAT_PAD_Y) as i32,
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
                    &mut image,
                    inner,
                    ink(),
                    &mut buffer,
                );
                let _ = bubble.image.set(image);
            }
            let t = bubble.reveal.value.clamp(0., 1.);
            p.draw_pixmap(
                b.x,
                b.y + ((1. - t) * 6. * s).round() as i32,
                bubble.image.get().unwrap().as_ref(),
                &PixmapPaint {
                    opacity: 0.42 + 0.58 * t,
                    ..Default::default()
                },
                Transform::identity(),
                None,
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
                    if dark() {
                        Color::rgba(220, 227, 223, 210)
                    } else {
                        Color::rgba(38, 46, 45, 210)
                    },
                    (14. * LABEL * s, SEMI, Align::Left),
                    false,
                );
            }
            self.draft.draw(
                &mut self.fonts,
                &mut self.cache,
                &mut p,
                field,
                text,
                s * LABEL,
            );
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
                ink(),
                (14. * size * s, SEMI, Align::Left),
                *state == PillState::Listening && !text.is_empty(),
            );
        }
        if let Some(b) = sky.mic {
            disc(&mut p, b, sky, s)?;
            microphone(&mut p, b, s);
        }
        if let Some(b) = sky.sessions {
            disc(&mut p, b, sky, s)?;
            let (x, y) = center(b);
            if let Some(frame) = rounded(
                Rect {
                    x: (x - 9. * s).round() as i32,
                    y: (y - 7.5 * s).round() as i32,
                    width: (18. * s).round() as u32,
                    height: (15. * s).round() as u32,
                },
                3. * s,
            ) {
                stroke(&mut p, &frame, ink(), 1.6 * s);
            }
            line(
                &mut p,
                (x - 3. * s, y - 7. * s),
                (x - 3. * s, y + 7. * s),
                ink(),
                1.6 * s,
            );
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
            disc(&mut p, b, sky, s)?;
            stop_button(&mut p, b);
        }
        if let Some(b) = layout.resume {
            disc(&mut p, b, sky, s)?;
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
            fill(p, &dot, if mark.paused { ink() } else { RED });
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
            ink(),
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
                    let controls: Vec<_> =
                        [Some(l.status), l.stop, l.resume, sky.mic, sky.sessions]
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

    fn conversation(renderer: &mut Renderer, answer: &str) -> PillLayout {
        let mut layout = layout(PillState::Ready, Locale::En, 2.);
        layout.sky_chat(
            &Chat {
                asked: Some("Where did you save the report?".into()),
                said: Some(answer.into()),
                ..Default::default()
            },
            &mut renderer.fonts,
        );
        layout
    }

    #[test]
    fn streaming_text_and_progress_keep_their_springs() {
        let mut renderer = Renderer::new();
        let mut initial = conversation(&mut renderer, "In");
        let sky = initial.sky.as_mut().unwrap();
        sky.appear(None, true, 0.);
        sky.advance(0.1);
        let progress = sky.chat[1].reveal.value;
        assert!(progress > 0. && progress < 1.);
        let mut update = conversation(&mut renderer, "In Documents.");
        let next = update.sky.as_mut().unwrap();
        next.appear(Some(sky), false, 0.11);
        assert!(next.chat[1].reveal.value > progress);
        next.advance(5.);
        assert!(!next.transitioning());
        assert_eq!(next.chat[1].reveal.value, 1.);

        let mut running = layout(PillState::Running, Locale::En, 1.);
        running.sky_chat(
            &Chat {
                progress: Some("Thinking…".into()),
                ..Default::default()
            },
            &mut renderer.fonts,
        );
        let sky = running.sky.as_mut().unwrap();
        assert_eq!(sky.chat[0].tone, Glass::Progress);
        sky.appear(None, true, 1.);
        sky.advance(1.1);
        let mut new = sky.clone();
        new.chat[0].text = "Reading…".into();
        new.appear(Some(sky), false, 1.1);
        assert_eq!(new.chat[0].reveal, sky.chat[0].reveal);
    }

    #[test]
    fn docking_into_the_editor_springs_back_without_shifting_the_sidebar_target() {
        let mut rest = layout(PillState::Ready, Locale::En, 1.);
        let previous = rest.sky.as_mut().unwrap();
        previous.dock(1.);
        let mut editor = layout(PillState::Editing, Locale::En, 1.);
        let sky = editor.sky.as_mut().unwrap();
        sky.appear(Some(previous), true, 1.01);
        let button = sky.sessions.unwrap();
        assert!(sky.motion.dock.value > 0.9);
        sky.advance(1.21);
        assert!(sky.motion.dock.value < 0.);
        sky.advance(4.);
        assert_eq!(sky.motion.dock.value, 0.);
        assert_eq!(sky.sessions, Some(button));
        assert!(!sky.transitioning());
    }

    #[test]
    fn glass_motion_repaints_and_settles_without_moving_controls() {
        let mut renderer = Renderer::new();
        let mut l = layout(PillState::Paused, Locale::En, 1.5);
        let stop = l.stop.unwrap();
        let play = l.resume.unwrap();
        let point = |r: Rect| Some((center(r).0 as i32, center(r).1 as i32));
        let paint =
            |r: &mut Renderer, l: &PillLayout| r.pill(&PillState::Paused, l, "", None).unwrap();
        let rest = paint(&mut renderer, &l);
        let sky = l.sky.as_mut().unwrap();
        sky.hover(point(play), 1.);
        sky.advance(1.3);
        sky.hover(point(stop), 1.3);
        sky.advance(1.38);
        assert!(sky.transitioning());
        assert!(sky.motion.center.value * sky.capsule.width as f32 > center(play).0);
        let active = paint(&mut renderer, &l);
        assert!(active.data() != rest.data());
        assert_eq!(l.stop, Some(stop));
        assert_eq!(l.resume, Some(play));
        let sky = l.sky.as_mut().unwrap();
        sky.hover(None, 1.38);
        sky.advance(2.);
        assert!(!sky.transitioning());
        assert!(rest.data() == paint(&mut renderer, &l).data());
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
        let (column, height) = (1350, 1320);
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
        let mut edit = layout(PillState::Editing, Locale::En, 1.5);
        let prompt = format!(
            "{}\nMake sure the final paragraph and cursor are visible.",
            "Describe the changes made to the report and put the most recent items first. "
                .repeat(38)
        );
        edit.fit_draft(&mut renderer, &prompt);
        let image = renderer
            .pill(&PillState::Editing, &edit, &prompt, None)
            .unwrap();
        save(&image, &dir.join("composer.png"));
        let mut chat = conversation(
            &mut renderer,
            "It’s in Documents, under Quarterly report.pdf.",
        );
        let mut strip = Pixmap::new(chat.bounds.width, 4 * (chat.bounds.height + 30)).unwrap();
        strip.fill(tiny_skia::Color::from_rgba8(38, 52, 84, 255));
        chat.sky.as_mut().unwrap().appear(None, true, 0.);
        for (i, t) in [0., 0.09, 0.16, 0.8].into_iter().enumerate() {
            chat.sky.as_mut().unwrap().advance(t);
            let image = renderer.pill(&PillState::Ready, &chat, "", None).unwrap();
            strip.draw_pixmap(
                0,
                i as i32 * (chat.bounds.height as i32 + 30),
                image.as_ref(),
                &Default::default(),
                Transform::identity(),
                None,
            );
            if i == 3 {
                save(&image, &dir.join("chat.png"));
            }
        }
        save(&strip, &dir.join("motion.png"));
        for size in [16, 24, 32, 48, 64, 128, 256] {
            save(&logo(size).unwrap(), &dir.join(format!("logo-{size}.png")));
        }
    }
}
