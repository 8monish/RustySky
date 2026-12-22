//! The introduction shown the first time RustySky opens.
use std::{f32::consts::TAU, sync::Arc};

use eframe::{
    egui::{
        self, Align2, Color32, FontId, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind,
        TextureHandle, Ui, Vec2, pos2, vec2,
    },
    egui_glow::{self, ShaderVersion},
    glow::{self, HasContext as _},
};

use crate::{
    BLUE,
    sound::{self, Cue, Sound},
};

pub const SIZE: Vec2 = vec2(960., 600.);
const WHITE: Color32 = Color32::WHITE;
const SOFT: Color32 = Color32::from_rgb(190, 208, 238);
const PALE: Color32 = Color32::from_rgb(168, 208, 255);
const BAR: Color32 = Color32::from_rgb(28, 30, 38);
const MIDDLE: f32 = SIZE.x / 2.;

const BIRTH: f32 = 2.3;
const TASK: &str = "Turn on dark mode";
const TYPING: (f32, f32) = (0.9, 0.055);
const SENT: f32 = 2.2;
const FLIPPED: f32 = 3.3;
const TAKEOVER: f32 = 1.7;
const ESCAPES: [f32; 2] = [3.3, 3.5];
const CHIPS: [&str; 10] = [
    "Ollama",
    "OpenAI",
    "LM Studio",
    "Gemini",
    "Anthropic",
    "llama.cpp",
    "DeepSeek",
    "Mistral",
    "OpenRouter",
    "MCP apps",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scene {
    Hello,
    Ask,
    Control,
    Models,
    Ready,
}

const SCENES: [Scene; 5] = [
    Scene::Hello,
    Scene::Ask,
    Scene::Control,
    Scene::Models,
    Scene::Ready,
];

impl Scene {
    /// Seconds until the next scene. The last one waits for the person.
    fn length(self) -> f32 {
        match self {
            Self::Hello => 6.6,
            Self::Ask => 5.8,
            Self::Control => 5.6,
            Self::Models => 6.2,
            Self::Ready => f32::INFINITY,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Hello => "Hi, I'm RustySky.",
            Self::Ask => "Tell me what you need.",
            Self::Control => "You stay in charge.",
            Self::Models => "Bring any AI you like.",
            Self::Ready => "Ready when you are.",
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::Hello => "I can see your screen and work your computer for you.",
            Self::Ask => "Say it or type it. I find the way and do the clicking.",
            Self::Control => "Move your mouse and I let go. Press Esc twice and I stop.",
            Self::Models => "One on this computer, one with your own key, or another app over MCP.",
            Self::Ready => "",
        }
    }

    fn cues(self) -> Vec<(f32, Cue)> {
        match self {
            Self::Hello => vec![(0., Cue::Gather), (BIRTH, Cue::Birth)],
            Self::Ask => {
                let mut cues = vec![(0., Cue::Whoosh)];
                cues.extend(
                    TASK.char_indices()
                        .filter(|(_, c)| *c != ' ')
                        .map(|(i, _)| (TYPING.0 + TYPING.1 * i as f32, Cue::Key(i as u8))),
                );
                cues.extend([(SENT, Cue::Whoosh), (FLIPPED, Cue::Click)]);
                cues.push((FLIPPED + 0.3, Cue::Pluck(4)));
                cues
            }
            Self::Control => vec![
                (0., Cue::Whoosh),
                (TAKEOVER, Cue::Pluck(0)),
                (ESCAPES[0], Cue::Click),
                (ESCAPES[1], Cue::Click),
            ],
            Self::Models => std::iter::once((0., Cue::Whoosh))
                .chain((0..CHIPS.len()).map(|i| (chip_at(i), Cue::Pluck(i as u8))))
                .collect(),
            Self::Ready => vec![(0., Cue::Whoosh), (0.35, Cue::Ready)],
        }
    }
}

fn chip_at(i: usize) -> f32 {
    0.7 + 0.2 * i as f32
}

/// 0 before `from`, 1 after `from + length`, and smooth between them.
fn ease(t: f32, from: f32, length: f32) -> f32 {
    let x = ((t - from) / length).clamp(0., 1.);
    x * x * (3. - 2. * x)
}

/// Like `ease`, but swings past 1 and settles.
fn spring(t: f32) -> f32 {
    if t <= 0. {
        return 0.;
    }
    1. - (-6. * t).exp() * (13. * t).cos()
}

/// Repeatable pseudo-random numbers from 0 to 1.
fn scatter(i: usize, salt: f32) -> f32 {
    ((i as f32 * 12.9898 + salt * 78.233).sin() * 43_758.547)
        .fract()
        .abs()
}

fn faded(color: Color32, opacity: f32) -> Color32 {
    color.gamma_multiply(opacity.clamp(0., 1.))
}

pub struct Intro {
    scene: usize,
    /// Seconds in this scene and in total. A slow frame delays the clock
    /// instead of skipping content.
    at: f32,
    clock: f32,
    cues: Vec<(f32, Cue)>,
    mark: Pos2,
    mark_size: f32,
    dawn: f32,
    sound: Sound,
    muted: bool,
    calm: bool,
    sky: Option<Arc<Sky>>,
    shortcut: Option<String>,
}

impl Intro {
    pub fn new(gl: Option<&Arc<glow::Context>>, shortcut: Option<String>) -> Self {
        Self::with(
            gl.and_then(|gl| Sky::new(gl)).map(Arc::new),
            shortcut,
            reduced_motion(),
            Sound::start(false),
        )
    }

    fn with(sky: Option<Arc<Sky>>, shortcut: Option<String>, calm: bool, sound: Sound) -> Self {
        let mut intro = Self {
            scene: 0,
            at: 0.,
            clock: 0.,
            cues: Vec::new(),
            mark: pos2(MIDDLE, 235.),
            mark_size: 150.,
            dawn: 0.,
            sound,
            muted: false,
            calm,
            sky,
            shortcut,
        };
        intro.enter(0);
        intro
    }

    /// Free what `new` made on the graphics card.
    pub fn destroy(&self, gl: &glow::Context) {
        if let Some(sky) = &self.sky {
            unsafe {
                gl.delete_program(sky.program);
                gl.delete_vertex_array(sky.vertices);
            }
        }
    }

    fn enter(&mut self, scene: usize) {
        self.scene = scene;
        self.at = 0.;
        self.cues = SCENES[scene].cues();
        self.cues.reverse();
    }

    fn next(&mut self) {
        if self.scene + 1 < SCENES.len() {
            // Skipping ahead must not leave the mark unborn.
            self.clock = self.clock.max(BIRTH);
            self.enter(self.scene + 1);
        }
    }

    fn tick(&mut self, dt: f32) {
        self.at += dt;
        self.clock += dt;
        while let Some((at, cue)) = self.cues.last().copied()
            && self.at >= at - sound::LATENCY
        {
            self.cues.pop();
            self.sound.play(cue);
        }
        if self.at >= SCENES[self.scene].length() {
            self.next();
        }
        let (target, size) = self.target();
        let follow = 1. - (-dt * if self.scene == 1 { 9. } else { 5. }).exp();
        self.mark += (target - self.mark) * follow;
        self.mark_size += (size - self.mark_size) * follow;
        let dawn = self.scene as f32 / (SCENES.len() - 1) as f32;
        self.dawn += (dawn - self.dawn) * (1. - (-dt * 1.2).exp());
    }

    /// Where the mark is heading and how large it should be.
    fn target(&self) -> (Pos2, f32) {
        let t = self.at;
        let float = if self.calm {
            0.
        } else {
            5. * (self.clock * 1.5).sin()
        };
        match SCENES[self.scene] {
            Scene::Hello => (pos2(MIDDLE, 235. + float), 150.),
            Scene::Ask if t < SENT => (pos2(MIDDLE - 196., 470.), 40.),
            Scene::Ask if t < FLIPPED + 0.3 => (pos2(MIDDLE + 142., 316.), 52.),
            // Step aside, so that the result can be seen.
            Scene::Ask => (pos2(MIDDLE + 250., 330. + float), 60.),
            // It circles until the person's pointer arrives.
            Scene::Control if t < TAKEOVER => {
                let turn = t * 2.6;
                (
                    pos2(MIDDLE + 130. * turn.cos(), 320. + 52. * turn.sin()),
                    64.,
                )
            }
            Scene::Control => (pos2(MIDDLE, 320.), if t < ESCAPES[1] { 58. } else { 40. }),
            Scene::Models => (pos2(MIDDLE, 352. + float), 104.),
            Scene::Ready => (pos2(MIDDLE, 190. + float), 132.),
        }
    }

    /// Draw one frame. Returns true once the person is done with it.
    pub fn show(&mut self, ui: &mut Ui, logo: &TextureHandle) -> bool {
        let ctx = ui.ctx().clone();
        let dt = ctx.input(|i| i.stable_dt).min(0.05);
        self.tick(dt);
        ctx.request_repaint();

        let window = ui.max_rect();
        // The layout is drawn on a fixed canvas and scaled to the window.
        let scale = (window.width() / SIZE.x).min(window.height() / SIZE.y);
        let canvas = Canvas {
            painter: ui.painter().clone(),
            origin: window.center() - SIZE * scale / 2.,
            scale,
        };
        let backdrop = ui.interact(
            window,
            ui.scope_id().with("backdrop"),
            Sense::click_and_drag(),
        );
        self.backdrop(&canvas, window);
        self.particles(&canvas);
        match SCENES[self.scene] {
            Scene::Ask => self.ask(&canvas),
            Scene::Control => self.control(&canvas),
            Scene::Models => self.models(&canvas),
            Scene::Hello | Scene::Ready => {}
        }
        self.draw_mark(&canvas, logo);
        self.words(&canvas);

        let mut finished = false;
        if SCENES[self.scene] == Scene::Ready {
            finished |= self.ready(ui, &canvas);
        } else {
            let dots = SCENES.len();
            for i in 0..dots {
                let x = MIDDLE + (i as f32 - (dots - 1) as f32 / 2.) * 16.;
                let on = if i == self.scene { 0.95 } else { 0.3 };
                canvas.dot(pos2(x, 572.), 3., faded(WHITE, on));
            }
        }
        finished |= self.corner(ui, &canvas);

        // Buttons handle these keys themselves while they have the focus.
        let free = ctx.memory(|m| m.focused().is_none());
        let (forward, escape) = ctx.input(|i| {
            use egui::Key::{ArrowRight, Enter, Escape, Space};
            let forward = i.key_pressed(Space) || i.key_pressed(Enter);
            (forward || i.key_pressed(ArrowRight), i.key_pressed(Escape))
        });
        if backdrop.drag_started() {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if backdrop.clicked() || (free && forward) {
            self.next();
        }
        finished || escape
    }

    fn backdrop(&self, canvas: &Canvas, window: Rect) {
        let Some(sky) = self.sky.clone() else {
            let mut mesh = egui::Mesh::default();
            for (at, color) in [
                (window.left_top(), Color32::from_rgb(6, 9, 24)),
                (window.right_top(), Color32::from_rgb(6, 9, 24)),
                (window.left_bottom(), Color32::from_rgb(24, 48, 110)),
                (window.right_bottom(), Color32::from_rgb(24, 48, 110)),
            ] {
                mesh.colored_vertex(at, color);
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(1, 2, 3);
            canvas.painter.add(Shape::mesh(mesh));
            return;
        };
        let mark = (canvas.at(self.mark) - window.center()) / window.height();
        let frame = SkyFrame {
            mark: vec2(mark.x, -mark.y),
            time: if self.calm { 20. } else { self.clock + 20. },
            // Without motion there is no shockwave or flash.
            birth: if self.calm { 60. } else { self.clock - BIRTH },
            dawn: self.dawn,
            glow: 0.55 * spring(self.clock - BIRTH).min(1.) * (self.mark_size / 110.).min(1.2),
        };
        canvas.painter.add(egui::PaintCallback {
            rect: window,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                let size = info.viewport_in_pixels();
                sky.paint(
                    painter.gl(),
                    vec2(size.width_px as f32, size.height_px as f32),
                    &frame,
                );
            })),
        });
    }

    fn particles(&self, canvas: &Canvas) {
        if self.calm || self.clock > BIRTH + 1.6 {
            return;
        }
        let center = pos2(MIDDLE, 235.);
        // Dust spirals inwards and becomes the mark.
        for i in 0..190 {
            let start = 0.95 * scatter(i, 1.);
            let place = |t: f32| {
                let x = ((t - start) / (BIRTH - start)).clamp(0., 1.);
                let pull = 1. - x * x * x;
                let angle = TAU * scatter(i, 2.) + 2.4 * (1. - pull);
                let reach = (260. + 420. * scatter(i, 3.)) * pull;
                (center + reach * Vec2::angled(angle), x)
            };
            let (at, x) = place(self.clock);
            if x > 0. && x < 1. {
                let (tail, _) = place(self.clock - 0.05);
                let color = if i % 3 == 0 { WHITE } else { PALE };
                let width = 1. + 1.6 * scatter(i, 4.);
                canvas.line(tail, at, width, faded(color, ease(x, 0., 0.35) * 0.85));
            }
        }
        // Sparks leave with the shockwave.
        let t = self.clock - BIRTH;
        if t > 0. {
            for i in 0..70 {
                let speed = 160. + 380. * scatter(i, 5.);
                let place = |t: f32| {
                    let far = speed * (1. - (-2.6 * t).exp()) / 1.4;
                    center + (60. + far) * Vec2::angled(TAU * scatter(i, 6.))
                };
                let left = 1. - t / (0.7 + 0.9 * scatter(i, 7.));
                if left > 0. {
                    canvas.line(place((t - 0.04).max(0.)), place(t), 1.8, faded(PALE, left));
                }
            }
        }
    }

    fn draw_mark(&self, canvas: &Canvas, logo: &TextureHandle) {
        let born = self.clock - BIRTH;
        let grown = if self.calm {
            ease(born, 0., 0.4)
        } else {
            spring(born)
        };
        if grown <= 0. {
            return;
        }
        let mut opacity = 1.;
        if SCENES[self.scene] == Scene::Control {
            opacity -= 0.45 * ease(self.at, TAKEOVER, 0.3);
        }
        // It dips as it presses the switch.
        let press = match SCENES[self.scene] {
            Scene::Ask => (1. - ((self.at - FLIPPED) / 0.14).abs()).max(0.),
            _ => 0.,
        };
        let size = self.mark_size * grown * (1. - 0.18 * press);
        let rect = Rect::from_center_size(self.mark, Vec2::splat(size));
        canvas.painter.image(
            logo.id(),
            canvas.rect(rect),
            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
            faded(WHITE, opacity),
        );
    }

    fn words(&self, canvas: &Canvas) {
        let scene = SCENES[self.scene];
        let (y, from) = match scene {
            Scene::Hello => (372., BIRTH + 0.5),
            Scene::Ready => (302., 0.25),
            _ => (92., 0.15),
        };
        let left = 1. - ease(self.at, scene.length() - 0.35, 0.35);
        for (text, size, y, from, color) in [
            (scene.title(), 40., y, from, WHITE),
            (scene.detail(), 18., y + 46., from + 0.45, SOFT),
        ] {
            let shown = ease(self.at, from, 0.55);
            let rise = if self.calm { 0. } else { 14. * (1. - shown) };
            canvas.text(
                pos2(MIDDLE, y + rise),
                Align2::CENTER_CENTER,
                text,
                size,
                faded(color, shown * left),
            );
        }
    }

    fn ask(&self, canvas: &Canvas) {
        let t = self.at;
        let shown = ease(t, 0.2, 0.4) * (1. - ease(t, Scene::Ask.length() - 0.35, 0.35));
        let dark = ease(t, FLIPPED, 0.35);
        // A small settings card, light until the switch is pressed.
        let card = Rect::from_center_size(pos2(MIDDLE, 300.), vec2(400., 150.));
        let paper = Color32::from_rgb(244, 246, 250).lerp_to_gamma(BAR, dark);
        let ink = Color32::from_rgb(28, 30, 38).lerp_to_gamma(WHITE, dark);
        canvas.fill(card, 18., faded(paper, shown));
        canvas.text(
            card.left_top() + vec2(26., 34.),
            Align2::LEFT_CENTER,
            "Display",
            15.,
            faded(ink, 0.55 * shown),
        );
        canvas.text(
            pos2(card.left() + 26., 316.),
            Align2::LEFT_CENTER,
            "Dark mode",
            20.,
            faded(ink, shown),
        );
        let switch = Rect::from_center_size(pos2(MIDDLE + 142., 316.), vec2(56., 32.));
        let off = Color32::from_rgb(196, 201, 212);
        canvas.fill(switch, 16., faded(off.lerp_to_gamma(BLUE, dark), shown));
        let knob = egui::lerp(switch.left() + 16. ..=switch.right() - 16., dark);
        canvas.dot(pos2(knob, 316.), 12., faded(WHITE, shown));
        let ripple = t - FLIPPED;
        if ripple > 0. && ripple < 0.7 && !self.calm {
            canvas.ring(
                switch.center(),
                26. + 110. * ripple,
                2.5,
                faded(PALE, 1. - ripple / 0.7),
            );
        }
        // The bar with the request being typed into it.
        let bar_shown = shown * (1. - ease(t, SENT, 0.25));
        let bar = Rect::from_center_size(pos2(MIDDLE, 470.), vec2(460., 60.));
        canvas.fill(bar, 30., faded(BAR, bar_shown));
        canvas.outline(bar, 30., faded(WHITE, 0.16 * bar_shown));
        let typed = ((t - TYPING.0) / TYPING.1).max(0.) as usize;
        let text: String = TASK.chars().take(typed).collect();
        let caret = if (t * 2.2).fract() < 0.6 { "|" } else { "" };
        canvas.text(
            pos2(bar.left() + 66., 470.),
            Align2::LEFT_CENTER,
            &format!("{text}{caret}"),
            18.,
            faded(WHITE, bar_shown),
        );
        let done = ease(t, FLIPPED + 0.35, 0.35) * shown;
        canvas.text(
            pos2(MIDDLE, 420.),
            Align2::CENTER_CENTER,
            "Done.",
            20.,
            faded(WHITE, done),
        );
    }

    fn control(&self, canvas: &Canvas) {
        let t = self.at;
        let left = 1. - ease(t, Scene::Control.length() - 0.35, 0.35);
        // The person's own pointer arrives, and the mark gives way.
        let come = ease(t, TAKEOVER - 0.8, 0.8);
        let from = pos2(870., 520.);
        let mut at = from + (pos2(MIDDLE + 74., 344.) - from) * come;
        if !self.calm && t > TAKEOVER {
            at += 9. * vec2((t * 3.1).sin(), (t * 2.3).cos()) * (t - TAKEOVER).min(1.);
        }
        canvas.pointer(at, faded(WHITE, come.min(1.) * left));
        let note = if t < ESCAPES[1] {
            ("Paused", ease(t, TAKEOVER, 0.3))
        } else {
            ("Stopped", ease(t, ESCAPES[1], 0.3))
        };
        canvas.text(
            pos2(MIDDLE, 392.),
            Align2::CENTER_CENTER,
            note.0,
            18.,
            faded(SOFT, note.1 * left),
        );
        let keys = ease(t, ESCAPES[0] - 0.8, 0.4) * left;
        for (press, x) in ESCAPES.into_iter().zip([-42., 42.]) {
            let down = (1. - ((t - press - 0.05) / 0.12).abs()).max(0.);
            canvas.key(pos2(MIDDLE + x, 478.), "Esc", 70., down, keys);
        }
    }

    fn models(&self, canvas: &Canvas) {
        let left = 1. - ease(self.at, Scene::Models.length() - 0.35, 0.35);
        for (i, name) in CHIPS.iter().enumerate() {
            let age = self.at - chip_at(i);
            let grown = if self.calm {
                ease(age, 0., 0.3)
            } else {
                spring(age)
            };
            if grown <= 0. {
                continue;
            }
            let spin = if self.calm { 0. } else { self.at * 0.12 };
            let angle = TAU * (i as f32 / CHIPS.len() as f32 + 0.04) + spin;
            let at = pos2(MIDDLE + 330. * angle.cos(), 352. + 138. * angle.sin());
            canvas.line(
                self.mark + (at - self.mark) * 0.25,
                self.mark + (at - self.mark) * (0.25 + 0.5 * grown.min(1.)),
                1.2,
                faded(PALE, 0.28 * left),
            );
            let width = 34. + 9.6 * name.len() as f32;
            let chip = Rect::from_center_size(at, vec2(width, 40.) * grown);
            canvas.fill(chip, 20. * grown, faded(BAR, 0.92 * left));
            canvas.outline(chip, 20. * grown, faded(PALE, 0.35 * left));
            canvas.text(
                at,
                Align2::CENTER_CENTER,
                name,
                17. * grown,
                faded(WHITE, left),
            );
        }
    }

    fn ready(&self, ui: &mut Ui, canvas: &Canvas) -> bool {
        let t = self.at;
        let shown = ease(t, 0.8, 0.5);
        let keys: Vec<&str> = match &self.shortcut {
            Some(shortcut) => shortcut.split('+').collect(),
            None => Vec::new(),
        };
        if keys.is_empty() {
            canvas.text(
                pos2(MIDDLE, 372.),
                Align2::CENTER_CENTER,
                "Click my bar on the screen whenever you want something done.",
                18.,
                faded(SOFT, shown),
            );
        } else {
            let widths: Vec<f32> = keys.iter().map(|k| 44. + 10. * k.len() as f32).collect();
            let gap = 14.;
            let total: f32 = widths.iter().sum::<f32>() + gap * (keys.len() - 1) as f32;
            // The keys press themselves every few seconds as a reminder.
            let beat = (t - 1.6).rem_euclid(2.6);
            let mut x = MIDDLE - total / 2.;
            for (key, width) in keys.iter().zip(&widths) {
                let down = if t > 1.6 && !self.calm {
                    (1. - ((beat - 0.12) / 0.14).abs()).max(0.)
                } else {
                    0.
                };
                canvas.key(pos2(x + width / 2., 366.), key, *width, down, shown);
                x += width + gap;
            }
            canvas.text(
                pos2(MIDDLE, 418.),
                Align2::CENTER_CENTER,
                "opens me from anywhere.",
                18.,
                faded(SOFT, shown),
            );
        }
        let shown = ease(t, 1.1, 0.5);
        let rect = canvas.rect(Rect::from_center_size(pos2(MIDDLE, 496.), vec2(220., 54.)));
        let label = egui::RichText::new("Choose my AI")
            .size(18. * canvas.scale)
            .color(faded(WHITE, shown));
        let button = egui::Button::new(label)
            .fill(faded(BLUE, shown))
            .corner_radius(27. * canvas.scale);
        // Also reachable by pressing Enter straight away.
        let response = ui.put(rect, button);
        if !ui.ctx().memory(|m| m.focused().is_some()) && t > 1.1 {
            response.request_focus();
        }
        response.clicked()
    }

    /// The sound and skip buttons. Returns true if the person skips.
    fn corner(&mut self, ui: &mut Ui, canvas: &Canvas) -> bool {
        let mut button = |x: f32, width: f32, text: &str| {
            let rect = canvas.rect(Rect::from_min_size(pos2(x, 18.), vec2(width, 32.)));
            let label = egui::RichText::new(text)
                .size(14. * canvas.scale)
                .color(faded(WHITE, 0.8));
            let button = egui::Button::new(label)
                .fill(faded(WHITE, 0.08))
                .corner_radius(16. * canvas.scale);
            ui.put(rect, button).clicked()
        };
        let text = if self.muted { "Sound off" } else { "Sound on" };
        if button(SIZE.x - 198., 100., text) {
            self.muted = !self.muted;
            self.sound.mute(self.muted);
        }
        SCENES[self.scene] != Scene::Ready && button(SIZE.x - 88., 70., "Skip")
    }
}

/// Draws in canvas coordinates.
struct Canvas {
    painter: Painter,
    origin: Pos2,
    scale: f32,
}

impl Canvas {
    fn at(&self, p: Pos2) -> Pos2 {
        self.origin + p.to_vec2() * self.scale
    }

    fn rect(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.at(r.min), self.at(r.max))
    }

    fn text(&self, at: Pos2, align: Align2, text: &str, size: f32, color: Color32) {
        if color.a() > 0 && !text.is_empty() {
            // Whole steps keep the font atlas small while text changes size.
            let size = (size * self.scale).round().max(1.);
            self.painter
                .text(self.at(at), align, text, FontId::proportional(size), color);
        }
    }

    fn line(&self, a: Pos2, b: Pos2, width: f32, color: Color32) {
        self.painter.line_segment(
            [self.at(a), self.at(b)],
            Stroke::new(width * self.scale, color),
        );
    }

    fn dot(&self, at: Pos2, radius: f32, color: Color32) {
        self.painter
            .circle_filled(self.at(at), radius * self.scale, color);
    }

    fn ring(&self, at: Pos2, radius: f32, width: f32, color: Color32) {
        self.painter.circle_stroke(
            self.at(at),
            radius * self.scale,
            Stroke::new(width * self.scale, color),
        );
    }

    fn fill(&self, r: Rect, radius: f32, color: Color32) {
        self.painter
            .rect_filled(self.rect(r), radius * self.scale, color);
    }

    fn outline(&self, r: Rect, radius: f32, color: Color32) {
        self.painter.rect_stroke(
            self.rect(r),
            radius * self.scale,
            Stroke::new(1.2 * self.scale, color),
            StrokeKind::Inside,
        );
    }

    /// A keyboard key. `down` moves it from resting to pressed.
    fn key(&self, center: Pos2, label: &str, width: f32, down: f32, opacity: f32) {
        let base = Rect::from_center_size(center + vec2(0., 5.), vec2(width, 48.));
        self.fill(base, 11., faded(Color32::from_rgb(12, 16, 32), opacity));
        let cap = base.translate(vec2(0., -5. + 5. * down));
        let face = Color32::from_rgb(54, 62, 88).lerp_to_gamma(BLUE, down);
        self.fill(cap, 11., faded(face, opacity));
        self.outline(cap, 11., faded(WHITE, 0.22 * opacity));
        self.text(
            cap.center(),
            Align2::CENTER_CENTER,
            label,
            17.,
            faded(WHITE, opacity),
        );
    }

    /// The familiar arrow, with its tip at `tip`.
    fn pointer(&self, tip: Pos2, color: Color32) {
        let at = |x: f32, y: f32| self.at(tip + vec2(x, y));
        let edge = Stroke::new(
            1.4 * self.scale,
            faded(Color32::from_rgb(12, 16, 32), f32::from(color.a()) / 255.),
        );
        // Two convex halves, because the painter only fills convex shapes.
        for half in [
            [at(0., 0.), at(0., 27.), at(6.6, 20.4)],
            [at(0., 0.), at(6.6, 20.4), at(19.4, 19.4)],
        ] {
            self.painter
                .add(Shape::convex_polygon(half.to_vec(), color, Stroke::NONE));
        }
        self.painter.add(Shape::closed_line(
            vec![at(0., 0.), at(0., 27.), at(6.6, 20.4), at(19.4, 19.4)],
            edge,
        ));
    }
}

struct SkyFrame {
    mark: Vec2,
    time: f32,
    birth: f32,
    dawn: f32,
    glow: f32,
}

/// The shader behind everything. Old drivers get a plain gradient instead.
struct Sky {
    program: glow::Program,
    vertices: glow::VertexArray,
}

impl Sky {
    fn new(gl: &glow::Context) -> Option<Self> {
        const VERTEX: &str = "void main() {
            vec2 corner = vec2(gl_VertexID & 1, gl_VertexID >> 1);
            gl_Position = vec4(corner * 4. - 1., 0., 1.);
        }";
        let version = ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            return None;
        }
        unsafe {
            let program = gl.create_program().ok()?;
            let mut ready = true;
            for (kind, source) in [
                (glow::VERTEX_SHADER, VERTEX),
                (glow::FRAGMENT_SHADER, include_str!("sky.frag")),
            ] {
                let Ok(shader) = gl.create_shader(kind) else {
                    ready = false;
                    break;
                };
                gl.shader_source(
                    shader,
                    &format!("{}{source}", version.version_declaration()),
                );
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    eprintln!("Sky shader: {}", gl.get_shader_info_log(shader));
                    ready = false;
                }
                gl.attach_shader(program, shader);
                // The program keeps it alive while it is attached.
                gl.delete_shader(shader);
            }
            if ready {
                gl.link_program(program);
                ready = gl.get_program_link_status(program);
            }
            let vertices = if ready {
                gl.create_vertex_array().ok()
            } else {
                None
            };
            let Some(vertices) = vertices else {
                gl.delete_program(program);
                return None;
            };
            Some(Self { program, vertices })
        }
    }

    fn paint(&self, gl: &glow::Context, size: Vec2, frame: &SkyFrame) {
        unsafe {
            gl.use_program(Some(self.program));
            let at = |name| gl.get_uniform_location(self.program, name);
            gl.uniform_2_f32(at("u_size").as_ref(), size.x, size.y);
            gl.uniform_2_f32(at("u_mark").as_ref(), frame.mark.x, frame.mark.y);
            for (name, value) in [
                ("u_time", frame.time),
                ("u_birth", frame.birth),
                ("u_dawn", frame.dawn),
                ("u_glow", frame.glow),
            ] {
                gl.uniform_1_f32(at(name).as_ref(), value);
            }
            gl.bind_vertex_array(Some(self.vertices));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }
}

/// Whether the person turned animations off in the system settings.
#[cfg(windows)]
fn reduced_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut animated = 1i32;
    let read = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animated).cast(), 0)
    };
    read != 0 && animated == 0
}

#[cfg(not(windows))]
fn reduced_motion() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_are_in_order_and_heard_before_their_scene_ends() {
        for scene in SCENES {
            let cues = scene.cues();
            assert!(cues.is_sorted_by_key(|(at, _)| *at), "{scene:?}");
            assert!(cues.iter().all(|(at, _)| *at < scene.length()));
        }
    }

    fn frame(intro: &mut Intro, ctx: &egui::Context, time: f64, events: Vec<egui::Event>) -> bool {
        let logo = ctx.load_texture("logo", egui::ColorImage::example(), Default::default());
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            time: Some(time),
            focused: true,
            events,
            ..Default::default()
        };
        let mut done = false;
        let mut output = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new())
                .show(ui, |ui| done = intro.show(ui, &logo));
        });
        // Nothing uploads textures here.
        output.textures_delta.clear();
        done
    }

    fn key(key: egui::Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]
    }

    #[test]
    fn plays_to_the_last_scene_and_waits_for_the_person() {
        for calm in [false, true] {
            let ctx = egui::Context::default();
            let shortcut = Some("Ctrl+Space".to_owned());
            let mut intro = Intro::with(None, shortcut, calm, Sound::silent());
            let mut time = 0.;
            for _ in 0..40 * 30 {
                time += 1. / 30.;
                assert!(!frame(&mut intro, &ctx, time, vec![]));
                assert!(intro.mark.is_finite() && intro.mark_size > 0.);
            }
            assert_eq!(SCENES[intro.scene], Scene::Ready);
            assert!(intro.cues.is_empty());
            // The button already has the focus, so Enter continues.
            let mut done = false;
            for events in [key(egui::Key::Enter), vec![], vec![]] {
                time += 1. / 30.;
                done |= frame(&mut intro, &ctx, time, events);
            }
            assert!(done);
        }
    }

    #[test]
    fn keys_move_on_or_skip() {
        let ctx = egui::Context::default();
        let mut intro = Intro::with(None, None, false, Sound::silent());
        assert!(!frame(&mut intro, &ctx, 0.1, key(egui::Key::Space)));
        assert_eq!(SCENES[intro.scene], Scene::Ask);
        assert!(intro.clock >= BIRTH);
        assert!(!frame(&mut intro, &ctx, 0.2, vec![]));
        assert!(frame(&mut intro, &ctx, 0.3, key(egui::Key::Escape)));
    }
}
