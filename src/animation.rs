use std::time::{Duration, Instant};

const ENTER_DURATION_MS: f32 = 190.0;
const HOLD_DURATION_MS: u64 = 750;
const EXIT_DURATION_MS: f32 = 160.0;
const FAST_EXIT_DURATION_MS: f32 = 90.0;

// Damped spring constants for crisp macOS-style scale pop-out (zero translation).
const SPRING_STIFFNESS: f32 = 460.0;
const SPRING_DAMPING: f32 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Hidden,
    Entering,
    Holding,
    Exiting,
}

#[derive(Debug, Clone, Copy)]
pub struct AnimFrame {
    pub alpha: f32,
    pub scale: f32,
}

pub struct CapsuleAnimator {
    phase: Phase,
    phase_start: Instant,
    last_tick: Instant,
    // Spring state for pop-out scale: settles from 0.78 to 1.0 in place.
    scale_pos: f32,
    scale_vel: f32,
    exit_duration_ms: f32,
    exit_start_alpha: f32,
    exit_start_scale: f32,
}

impl CapsuleAnimator {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            phase: Phase::Hidden,
            phase_start: now,
            last_tick: now,
            scale_pos: 1.0,
            scale_vel: 0.0,
            exit_duration_ms: EXIT_DURATION_MS,
            exit_start_alpha: 1.0,
            exit_start_scale: 1.0,
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn hold_duration(&self) -> Duration {
        Duration::from_millis(HOLD_DURATION_MS)
    }

    pub fn trigger(&mut self, now: Instant) {
        let was_visible = self.phase != Phase::Hidden;
        if was_visible {
            // Lock in place, cancel fade-out / pop-out, reset hold timer.
            self.phase = Phase::Holding;
            self.phase_start = now;
            self.last_tick = now;
            self.scale_pos = 1.0;
            self.scale_vel = 0.0;
        } else {
            self.phase = Phase::Entering;
            self.phase_start = now;
            self.last_tick = now;
            self.scale_pos = 0.78;
            self.scale_vel = 0.0;
        }
    }

    pub fn force_hide(&mut self, now: Instant) {
        self.phase = Phase::Hidden;
        self.phase_start = now;
        self.last_tick = now;
        self.scale_pos = 1.0;
        self.scale_vel = 0.0;
    }

    pub fn begin_exit(&mut self, now: Instant) {
        self.start_exit(now, EXIT_DURATION_MS);
    }

    /// Seamlessly transitions from `Entering` or `Holding` into a rapid 90 ms fade-out
    /// when the user begins typing.
    pub fn begin_fast_exit(&mut self, now: Instant) {
        self.start_exit(now, FAST_EXIT_DURATION_MS);
    }

    fn start_exit(&mut self, now: Instant, duration_ms: f32) {
        if self.phase == Phase::Holding || self.phase == Phase::Entering {
            let cur = self.current_frame(now);
            self.exit_start_alpha = cur.alpha.clamp(0.0, 1.0);
            self.exit_start_scale = cur.scale.clamp(0.75, 1.10);
            self.exit_duration_ms = duration_ms;
            self.phase = Phase::Exiting;
            self.phase_start = now;
            self.last_tick = now;
        }
    }

    fn current_frame(&self, now: Instant) -> AnimFrame {
        match self.phase {
            Phase::Hidden => AnimFrame {
                alpha: 0.0,
                scale: 1.0,
            },
            Phase::Holding => AnimFrame {
                alpha: 1.0,
                scale: 1.0,
            },
            Phase::Entering => {
                let elapsed = now
                    .saturating_duration_since(self.phase_start)
                    .as_secs_f32()
                    * 1000.0;
                let t = (elapsed / ENTER_DURATION_MS).clamp(0.0, 1.0);
                AnimFrame {
                    alpha: ease_out_cubic(t),
                    scale: self.scale_pos,
                }
            }
            Phase::Exiting => {
                let elapsed = now
                    .saturating_duration_since(self.phase_start)
                    .as_secs_f32()
                    * 1000.0;
                let t = (elapsed / self.exit_duration_ms).clamp(0.0, 1.0);
                let eased = ease_in_out_smooth(t);
                AnimFrame {
                    alpha: lerp(self.exit_start_alpha, 0.0, eased),
                    scale: lerp(self.exit_start_scale, 0.88, eased),
                }
            }
        }
    }

    /// Advances the spring scale pop-out and state machine.
    pub fn step(&mut self, now: Instant) -> (AnimFrame, Phase) {
        let raw_dt = now.saturating_duration_since(self.last_tick).as_secs_f32();
        self.last_tick = now;
        let dt = raw_dt.clamp(0.0, 0.05);

        match self.phase {
            Phase::Hidden => (
                AnimFrame {
                    alpha: 0.0,
                    scale: 1.0,
                },
                Phase::Hidden,
            ),
            Phase::Entering => {
                let substeps = 4;
                let h = dt / substeps as f32;
                for _ in 0..substeps {
                    let asc = -SPRING_STIFFNESS * (self.scale_pos - 1.0)
                        - SPRING_DAMPING * self.scale_vel;
                    self.scale_vel += asc * h;
                    self.scale_pos += self.scale_vel * h;
                }

                let elapsed = now
                    .saturating_duration_since(self.phase_start)
                    .as_secs_f32()
                    * 1000.0;
                let t = (elapsed / ENTER_DURATION_MS).clamp(0.0, 1.0);
                let alpha = ease_out_cubic(t);

                if t >= 1.0 {
                    self.phase = Phase::Holding;
                    self.phase_start = now;
                    self.scale_pos = 1.0;
                    self.scale_vel = 0.0;
                    (
                        AnimFrame {
                            alpha: 1.0,
                            scale: 1.0,
                        },
                        Phase::Holding,
                    )
                } else {
                    (
                        AnimFrame {
                            alpha,
                            scale: self.scale_pos,
                        },
                        Phase::Entering,
                    )
                }
            }
            Phase::Holding => (
                AnimFrame {
                    alpha: 1.0,
                    scale: 1.0,
                },
                Phase::Holding,
            ),
            Phase::Exiting => {
                let elapsed = now
                    .saturating_duration_since(self.phase_start)
                    .as_secs_f32()
                    * 1000.0;
                let t = (elapsed / self.exit_duration_ms).clamp(0.0, 1.0);
                let eased = ease_in_out_smooth(t);
                let alpha = lerp(self.exit_start_alpha, 0.0, eased);
                let scale = lerp(self.exit_start_scale, 0.88, eased);

                if t >= 1.0 {
                    self.phase = Phase::Hidden;
                    (AnimFrame { alpha: 0.0, scale }, Phase::Hidden)
                } else {
                    (AnimFrame { alpha, scale }, Phase::Exiting)
                }
            }
        }
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

#[inline]
fn ease_in_out_smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popout_transitions_through_all_phases() {
        let mut anim = CapsuleAnimator::new();
        let t0 = Instant::now();
        assert_eq!(anim.phase(), Phase::Hidden);

        anim.trigger(t0);
        assert_eq!(anim.phase(), Phase::Entering);

        let (mid, phase) = anim.step(t0 + Duration::from_millis(48));
        assert_eq!(phase, Phase::Entering);
        assert!(mid.alpha > 0.0 && mid.alpha < 1.0);
        assert!(mid.scale > 0.78);

        let (settled, phase) = anim.step(t0 + Duration::from_millis(210));
        assert_eq!(phase, Phase::Holding);
        assert!((settled.alpha - 1.0).abs() < 1e-4);
        assert!((settled.scale - 1.0).abs() < 1e-4);

        let exit_start = t0 + Duration::from_millis(960);
        anim.begin_exit(exit_start);
        assert_eq!(anim.phase(), Phase::Exiting);

        let (done, phase) = anim.step(exit_start + Duration::from_millis(180));
        assert_eq!(phase, Phase::Hidden);
        assert!(done.alpha <= 1e-4);
    }

    #[test]
    fn rapid_retrigger_locks_scale_and_interrupts_exit() {
        let mut anim = CapsuleAnimator::new();
        let t0 = Instant::now();
        anim.trigger(t0);
        assert_eq!(anim.phase(), Phase::Entering);

        // Retrigger while still entering -> snaps to Holding cleanly.
        let t1 = t0 + Duration::from_millis(40);
        anim.trigger(t1);
        assert_eq!(anim.phase(), Phase::Holding);
        let (f1, p1) = anim.step(t1);
        assert_eq!(p1, Phase::Holding);
        assert!((f1.alpha - 1.0).abs() < 1e-5);
        assert!((f1.scale - 1.0).abs() < 1e-5);

        // Begin exit, then retrigger -> cancels exit and locks static Holding frame.
        let t2 = t1 + Duration::from_millis(750);
        anim.begin_exit(t2);
        let (_, p2) = anim.step(t2 + Duration::from_millis(60));
        assert_eq!(p2, Phase::Exiting);

        let t3 = t2 + Duration::from_millis(70);
        anim.trigger(t3);
        let (f3, p3) = anim.step(t3);
        assert_eq!(p3, Phase::Holding);
        assert!((f3.alpha - 1.0).abs() < 1e-5);
        assert!((f3.scale - 1.0).abs() < 1e-5);
    }

    #[test]
    fn fast_exit_interrupts_entering_and_holding_smoothly() {
        let mut anim = CapsuleAnimator::new();
        let t0 = Instant::now();
        anim.trigger(t0);
        let (entering_frame, _) = anim.step(t0 + Duration::from_millis(48));

        // Interrupt during Entering: preserves current alpha seamlessly and finishes in 90 ms.
        let t_cut = t0 + Duration::from_millis(48);
        anim.begin_fast_exit(t_cut);
        assert_eq!(anim.phase(), Phase::Exiting);
        let (start_exit, _) = anim.step(t_cut);
        assert!((start_exit.alpha - entering_frame.alpha).abs() < 1e-4);

        let (done, phase) = anim.step(t_cut + Duration::from_millis(95));
        assert_eq!(phase, Phase::Hidden);
        assert!(done.alpha <= 1e-4);

        // Interrupt during Holding: finishes in 90 ms.
        let t1 = t_cut + Duration::from_millis(200);
        anim.trigger(t1);
        anim.step(t1 + Duration::from_millis(200));
        assert_eq!(anim.phase(), Phase::Holding);

        let t_hold_cut = t1 + Duration::from_millis(220);
        anim.begin_fast_exit(t_hold_cut);
        let (mid, phase_mid) = anim.step(t_hold_cut + Duration::from_millis(45));
        assert_eq!(phase_mid, Phase::Exiting);
        assert!(mid.alpha > 0.1 && mid.alpha < 0.9);
        let (_, phase_end) = anim.step(t_hold_cut + Duration::from_millis(95));
        assert_eq!(phase_end, Phase::Hidden);
    }

    #[test]
    fn easing_curves_are_nonlinear() {
        assert!((ease_out_cubic(0.5) - 0.875).abs() < 1e-5);
        assert!(ease_in_out_smooth(0.25) < 0.25);
        assert!(ease_in_out_smooth(0.75) > 0.75);
    }
}
