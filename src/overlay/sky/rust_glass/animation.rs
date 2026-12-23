//! Scalar springs and tests from rust-glass 0.4.0, src/animation.rs.
//! Copyright (c) 2026 Mohammad Amara. MIT, see THIRD_PARTY_LICENSES/rust-glass-MIT.txt.
//! Omitted geometry-dependent types and crate-specific examples.

/// How a spring moves, in the SwiftUI convention.
///
/// `response` is the period of the undamped spring in seconds: smaller is
/// faster. `damping` is the damping ratio: 1 arrives without overshoot, lower
/// values bounce.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    /// Period of the undamped spring, in seconds.
    pub response: f32,
    /// Damping ratio. 1 is critically damped.
    pub damping: f32,
}

impl Tuning {
    /// Creates a tuning from a response in seconds and a damping ratio.
    pub const fn new(response: f32, damping: f32) -> Self {
        Self { response, damping }
    }
    /// Fast and without overshoot. For color and opacity.
    pub const SNAP: Tuning = Tuning::new(0.22, 1.0);
    /// The default for position and size.
    pub const SMOOTH: Tuning = Tuning::new(0.38, 0.86);
    /// Lifts, presses and stretches.
    pub const PRESS: Tuning = Tuning::new(0.36, 0.62);
    /// A clear wobble, for menus and drops.
    pub const BOUNCY: Tuning = Tuning::new(0.48, 0.68);
}

/// A value that follows its target like a damped spring.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spring {
    /// Current value.
    pub value: f32,
    /// Current velocity, in units per second.
    pub velocity: f32,
    started: bool,
}

impl Spring {
    /// How close [`Self::step`] comes to the target before it stops: half a
    /// step of an 8 bit color for values from 0 to 1, such as opacity, and a
    /// few thousandths of a pixel for positions in points.
    pub const PRECISION: f32 = 0.002;

    /// Creates a spring resting at `value`.
    pub fn new(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
            started: true,
        }
    }

    /// Moves towards `target` by `dt` seconds and returns `true` while still
    /// moving.
    ///
    /// The first step of a [`Default`] spring jumps straight to the target,
    /// so a widget never animates in from zero by accident.
    ///
    /// The step uses the exact solution of the damped oscillator, so the
    /// result is the same at any frame rate and a long frame cannot make it
    /// unstable. The spring stops once the rest of its motion stays within
    /// [`Self::PRECISION`] of the target.
    pub fn step(&mut self, target: f32, tuning: Tuning, dt: f32) -> bool {
        self.step_within(target, tuning, dt, Self::PRECISION)
    }

    /// Like [`Self::step`], but stops once the rest of the motion stays
    /// within `precision` of the target, in the units of the value. Use it
    /// for values whose units are large, such as a speed in points per
    /// second, so the window goes idle as soon as nothing visible moves.
    pub fn step_within(&mut self, target: f32, tuning: Tuning, dt: f32, precision: f32) -> bool {
        if !self.started {
            *self = Spring::new(target);
            return false;
        }
        let w = std::f32::consts::TAU / tuning.response.max(0.01);
        let z = tuning.damping.clamp(0.05, 1.0);
        let x0 = self.value - target;
        let v0 = self.velocity;
        let (x, v, reach) = if z > 0.999 {
            let c = v0 + w * x0;
            let e = (-w * dt).exp();
            let (x, v) = ((x0 + c * dt) * e, (v0 - w * c * dt) * e);
            // From here x(t) = (x + c t) e^(-w t), and t e^(-w t) peaks at
            // 1 / (e w).
            (
                x,
                v,
                x.abs() + (v + w * x).abs() / (std::f32::consts::E * w),
            )
        } else {
            let wd = w * (1.0 - z * z).sqrt();
            let e = (-z * w * dt).exp();
            let (s, c) = (wd * dt).sin_cos();
            let b = (v0 + z * w * x0) / wd;
            let (x, v) = (
                e * (x0 * c + b * s),
                e * (v0 * c - (z * w * b + wd * x0) * s),
            );
            // The envelope of the oscillation from here on.
            (x, v, x.hypot((v + z * w * x) / wd))
        };
        self.value = target + x;
        self.velocity = v;
        if reach < precision {
            self.value = target;
            self.velocity = 0.0;
            return false;
        }
        true
    }

    /// Jumps to `value` and stops.
    pub fn set(&mut self, value: f32) {
        *self = Spring::new(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_step_snaps() {
        let mut s = Spring::default();
        assert!(!s.step(5.0, Tuning::PRESS, 0.016));
        assert_eq!(s.value, 5.0);
    }

    #[test]
    fn frame_rate_independent() {
        let run = |dt: f32, n: usize| {
            let mut s = Spring::new(0.0);
            for _ in 0..n {
                s.step(1.0, Tuning::PRESS, dt);
            }
            s.value
        };
        assert!((run(1.0 / 60.0, 12) - run(1.0 / 240.0, 48)).abs() < 1e-3);
    }

    #[test]
    fn settles_and_overshoots_only_when_underdamped() {
        let peak = |t: Tuning| {
            let mut s = Spring::new(0.0);
            let mut peak: f32 = 0.0;
            for _ in 0..400 {
                s.step(1.0, t, 1.0 / 120.0);
                peak = peak.max(s.value);
            }
            assert_eq!(s.value, 1.0);
            peak
        };
        assert!(peak(Tuning::PRESS) > 1.02);
        assert!(peak(Tuning::SNAP) <= 1.0001);
    }

    #[test]
    fn stops_when_the_rest_is_invisible() {
        // Every frame after a spring stops would have moved it by less than
        // its precision.
        for tuning in [Tuning::SNAP, Tuning::SMOOTH, Tuning::PRESS, Tuning::BOUNCY] {
            let mut s = Spring::new(0.0);
            let mut frames = 0;
            while s.step(1.0, tuning, 1.0 / 60.0) {
                frames += 1;
            }
            assert!(frames < 120, "{tuning:?} took {frames} frames");
            let mut free = Spring::new(0.0);
            let mut worst: f32 = 0.0;
            for i in 0..600 {
                free.step_within(1.0, tuning, 1.0 / 60.0, 0.0);
                if i >= frames {
                    worst = worst.max((free.value - 1.0).abs());
                }
            }
            assert!(worst < Spring::PRECISION, "{tuning:?} still moves {worst}");
        }
    }

    #[test]
    fn survives_huge_frames() {
        let mut s = Spring::new(0.0);
        s.step(100.0, Tuning::BOUNCY, 5.0);
        assert!((s.value - 100.0).abs() < 1.0);
    }
}
