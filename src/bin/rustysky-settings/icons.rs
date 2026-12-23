//! Resolution-independent marks for the desktop windows. Geometry is in a 24-point square.
use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, vec2};
use std::f32::consts::{FRAC_PI_4, TAU};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Minimize,
    Maximize,
    Restore,
    Close,
    Sidebar,
    NewChat,
    Temporary,
    Settings,
    Sun,
    Moon,
    Copy,
    Reuse,
    More,
    Send,
    Stop,
    Play,
    Timer,
    Edit,
    Check,
    Trash,
    Search,
    Up,
    Bar,
    Cancel,
}

impl Icon {
    pub fn label(self) -> &'static str {
        match self {
            Self::Minimize => "Minimize",
            Self::Maximize => "Maximize",
            Self::Restore => "Restore window",
            Self::Close => "Close",
            Self::Sidebar => "Toggle sidebar",
            Self::NewChat => "New session",
            Self::Temporary => "New temporary chat",
            Self::Settings => "Settings",
            Self::Sun => "Switch to light mode",
            Self::Moon => "Switch to dark mode",
            Self::Copy => "Copy",
            Self::Reuse => "Reuse",
            Self::More => "Manage session",
            Self::Send => "Send",
            Self::Stop => "Stop",
            Self::Play => "Resume",
            Self::Timer => "Persistent mode",
            Self::Edit => "Edit",
            Self::Check => "Save",
            Self::Trash => "Delete",
            Self::Search => "Search",
            Self::Up => "Move up",
            Self::Bar => "Minimize to bar",
            Self::Cancel => "Cancel",
        }
    }

    pub fn paint(self, painter: &Painter, center: Pos2, size: f32, color: Color32) {
        let s = size / 24.;
        let p = |x: f32, y: f32| center + vec2(x - 12., y - 12.) * s;
        let stroke = Stroke::new((1.85 * s).max(1.), color);
        let line = |points: &[(f32, f32)]| {
            let path: Vec<_> = points.iter().map(|&(x, y)| p(x, y)).collect();
            painter.add(Shape::line(path, stroke));
        };
        let rect = |x: f32, y: f32, w: f32, h: f32, r: f32| {
            painter.rect_stroke(
                Rect::from_min_max(p(x, y), p(x + w, y + h)),
                r * s,
                stroke,
                StrokeKind::Middle,
            );
        };
        let ring = |x: f32, y: f32, r: f32| {
            painter.circle_stroke(p(x, y), r * s, stroke);
        };
        let arc = |c: Pos2, r: f32, a: f32, b: f32| {
            let path = (0..=28)
                .map(|i| c + Vec2::angled(a + (b - a) * (i as f32 / 28.)) * r * s)
                .collect();
            painter.add(Shape::line(path, stroke));
        };
        match self {
            Self::Minimize => line(&[(5., 12.), (19., 12.)]),
            Self::Maximize => rect(5., 5., 14., 14., 2.),
            Self::Restore => {
                line(&[
                    (8., 5.),
                    (8., 4.),
                    (19., 4.),
                    (20., 5.),
                    (20., 16.),
                    (19., 16.),
                ]);
                rect(4., 8., 12., 12., 2.);
            }
            Self::Close | Self::Cancel => {
                line(&[(5.5, 5.5), (18.5, 18.5)]);
                line(&[(5.5, 18.5), (18.5, 5.5)]);
            }
            Self::Sidebar => {
                rect(2.5, 4., 19., 16., 3.);
                line(&[(9., 4.), (9., 20.)]);
            }
            Self::NewChat => {
                line(&[
                    (12., 4.),
                    (5., 4.),
                    (3., 6.),
                    (3., 19.),
                    (5., 21.),
                    (18., 21.),
                    (20., 19.),
                    (20., 12.),
                ]);
                line(&[
                    (9., 15.),
                    (10., 11.),
                    (18., 3.),
                    (20., 3.),
                    (21., 4.),
                    (21., 6.),
                    (13., 14.),
                    (9., 15.),
                ]);
                line(&[(16., 5.), (19., 8.)]);
            }
            Self::Temporary => {
                for i in 0..8 {
                    let a = i as f32 * FRAC_PI_4;
                    if i != 2 {
                        arc(p(12., 11.), 8.6, a + 0.14, a + FRAC_PI_4 - 0.14);
                    }
                }
                line(&[(6.9, 17.9), (5.5, 21.5), (10.8, 19.5)]);
                for x in [8.5, 12., 15.5] {
                    painter.circle_filled(p(x, 11.), s, color);
                }
            }
            Self::Settings => {
                let mut points = Vec::with_capacity(32);
                for tooth in 0..8 {
                    for (a, r) in [(-0.29, 7.8), (-0.14, 10.), (0.14, 10.), (0.29, 7.8)] {
                        points.push(center + Vec2::angled(tooth as f32 * FRAC_PI_4 + a) * r * s);
                    }
                }
                painter.add(Shape::closed_line(points, stroke));
                ring(12., 12., 3.25);
            }
            Self::Sun => {
                ring(12., 12., 4.7);
                for n in 0..8 {
                    let d = Vec2::angled(n as f32 * FRAC_PI_4) * s;
                    painter.line_segment([center + d * 8., center + d * 10.75], stroke);
                }
            }
            Self::Moon => {
                arc(center, 9.2, -1.79, -TAU + 0.22);
                arc(p(18., 6.), 8.54, 1.212, 3.5);
            }
            Self::Copy => {
                rect(8., 8., 13., 13., 2.6);
                line(&[
                    (5., 16.),
                    (4., 16.),
                    (3., 15.),
                    (3., 5.),
                    (5., 3.),
                    (15., 3.),
                    (16., 4.),
                    (16., 5.),
                ]);
            }
            Self::Reuse => {
                line(&[(9., 4.), (3., 10.), (9., 16.)]);
                line(&[
                    (3., 10.),
                    (13., 10.),
                    (16., 10.6),
                    (18.5, 12.),
                    (20., 14.5),
                    (21., 19.),
                ]);
            }
            Self::More => {
                for x in [5., 12., 19.] {
                    painter.circle_filled(p(x, 12.), 1.8 * s, color);
                }
            }
            Self::Send | Self::Up => {
                line(&[(5., 11.), (12., 4.), (19., 11.)]);
                line(&[(12., 4.), (12., 20.)]);
            }
            Self::Stop => {
                painter.rect_filled(Rect::from_min_max(p(5., 5.), p(19., 19.)), 3. * s, color);
            }
            Self::Play => {
                painter.add(Shape::convex_polygon(
                    vec![p(6., 4.), p(20., 12.), p(6., 20.)],
                    color,
                    Stroke::NONE,
                ));
            }
            Self::Timer => {
                ring(12., 13.7, 8.2);
                line(&[(9., 2.), (15., 2.)]);
                line(&[(12., 2.), (12., 5.5)]);
                line(&[(12., 13.7), (15.5, 10.2)]);
                line(&[(18., 7.8), (20., 5.8)]);
            }
            Self::Edit => {
                line(&[
                    (3., 21.),
                    (4.5, 15.),
                    (17., 2.5),
                    (19., 2.5),
                    (21.5, 5.),
                    (21.5, 7.),
                    (9., 19.5),
                    (3., 21.),
                ]);
                line(&[(14., 5.5), (18.5, 10.)]);
            }
            Self::Check => line(&[(4., 12.), (10., 18.), (20., 6.)]),
            Self::Trash => {
                line(&[(3., 6.), (21., 6.)]);
                line(&[
                    (6., 6.),
                    (7., 19.),
                    (8.5, 21.),
                    (15.5, 21.),
                    (17., 19.),
                    (18., 6.),
                ]);
                line(&[(9., 6.), (9., 3.), (15., 3.), (15., 6.)]);
                for x in [10., 14.] {
                    line(&[(x, 10.), (x, 17.)]);
                }
            }
            Self::Search => {
                ring(10., 10., 7.);
                line(&[(15., 15.), (21., 21.)]);
            }
            Self::Bar => {
                rect(2., 13., 20., 7., 3.5);
                line(&[(12., 2.), (12., 9.)]);
                line(&[(8., 5.), (12., 9.), (16., 5.)]);
            }
        }
    }
}
