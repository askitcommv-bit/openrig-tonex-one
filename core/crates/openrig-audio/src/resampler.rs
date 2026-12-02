//! Adaptive sample-rate converter and quartz clock-drift compensator.
//!
//! When bridging two independent hardware audio devices (e.g., ToneX One USB In -> PC Speakers Out),
//! the two devices may run at different nominal sample rates (44.1 kHz vs 48 kHz) AND always have
//! slightly different physical crystal oscillators (+/- 10..200 ppm).
//!
//! `AdaptiveResampler` pulls frames from an SPSC ring buffer using a 4-point Catmull-Rom cubic
//! fractional interpolator (~1.5 samples algorithmic latency) steered by a smooth PI control loop
//! that locks the ring fill level to `target_fill_frames` without audible glitches or pitch wobble.

use crate::ringbuf::RingConsumer;

/// Output of one `AdaptiveResampler::process_block` call.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResampleStats {
    /// Current adaptive clock-drift compensation in parts per million (`ppm`).
    pub drift_ppm: f32,
    /// Number of xrun (underrun or extreme overrun) events that occurred during this block.
    pub xruns_in_block: u64,
}

/// Real-time adaptive fractional resampler + critically damped PI drift controller.
pub struct AdaptiveResampler {
    src_rate: f64,
    dst_rate: f64,
    nominal_ratio: f64,
    target_fill: f64,
    max_target_fill: f64,
    max_fill_before_trim: usize,

    // 4-point Catmull-Rom history window: `h[0]` (oldest) .. `h[3]` (newest).
    // Interpolation happens between `h[1]` (at frac=0) and `h[2]` (at frac=1).
    h: [[f32; 2]; 4],
    frac: f64,
    primed: bool,

    // Critically-damped PI controller state (units: seconds & dimensionless skew)
    smoothed_err_sec: f64,
    integral_skew: f64,
    current_skew: f64,
    fade_gain: f32,
}

impl AdaptiveResampler {
    /// Creates a new resampler bridging `src_rate` Hz -> `dst_rate` Hz while holding the
    /// SPSC ring buffer steady around `target_fill_frames` (in source-rate frames).
    pub fn new(src_rate: u32, dst_rate: u32, target_fill_frames: usize) -> Self {
        let sr = src_rate.max(8_000) as f64;
        let dr = dst_rate.max(8_000) as f64;
        let nominal_ratio = sr / dr;
        let target = target_fill_frames.max(48) as f64;
        // Allow bounded auto-adaptation if actual USB packet bursts exceed advertised period.
        let max_target = (target * 2.0).max(target + 384.0);
        // Allow generous headroom before hard-trimming so normal jitter is absorbed smoothly by PI.
        let max_trim = ((max_target as usize) * 3).max(target_fill_frames + 1024);
        Self {
            src_rate: sr,
            dst_rate: dr,
            nominal_ratio,
            target_fill: target,
            max_target_fill: max_target,
            max_fill_before_trim: max_trim,
            h: [[0.0; 2]; 4],
            frac: 0.0,
            primed: false,
            smoothed_err_sec: 0.0,
            integral_skew: 0.0,
            current_skew: 0.0,
            fade_gain: 0.0,
        }
    }

    #[inline]
    pub fn target_fill_frames(&self) -> usize {
        self.target_fill as usize
    }

    /// Smoothly raises the target ring midpoint if observed hardware capture packets are larger
    /// than the driver's advertised period (e.g. `usbaudio.sys` 10 ms bursts on a 2.67 ms stream).
    #[inline]
    pub fn ensure_min_target_fill(&mut self, min_target_frames: usize) {
        let desired = (min_target_frames as f64).min(self.max_target_fill);
        if desired > self.target_fill {
            self.target_fill = desired;
            let needed_trim = (desired as usize * 3).max(desired as usize + 1024);
            if needed_trim > self.max_fill_before_trim {
                self.max_fill_before_trim = needed_trim;
            }
        }
    }

    #[inline]
    pub fn drift_ppm(&self) -> f32 {
        (self.current_skew * 1_000_000.0) as f32
    }

    /// Computes Catmull-Rom cubic interpolation between `y1` and `y2` at `t in [0, 1]`.
    #[inline]
    fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
        let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
        let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let a2 = -0.5 * y0 + 0.5 * y2;
        let a3 = y1;
        ((a0 * t + a1) * t + a2) * t + a3
    }

    #[inline]
    fn shift_in(&mut self, sample: [f32; 2]) {
        self.h[0] = self.h[1];
        self.h[1] = self.h[2];
        self.h[2] = self.h[3];
        self.h[3] = sample;
    }

    /// Generates exactly `out.len()` destination-rate stereo frames by pulling from `ring`.
    pub fn process_block(
        &mut self,
        ring: &mut RingConsumer<[f32; 2]>,
        out: &mut [[f32; 2]],
    ) -> ResampleStats {
        let mut xruns = 0u64;
        if out.is_empty() {
            return ResampleStats {
                drift_ppm: self.drift_ppm(),
                xruns_in_block: 0,
            };
        }

        // Wait until ring has filled to `target_fill + half_block` before starting initial
        // playback so the very first block finishes symmetrically centered around `target_fill`
        // instead of immediately underrunning when `out.len()` is large (e.g. 512 samples).
        if !self.primed {
            let half_block = (0.5 * out.len() as f64 * self.nominal_ratio).ceil() as usize;
            let need = ((self.target_fill as usize) + half_block + 4)
                .min(ring.capacity().saturating_sub(16))
                .max(4);
            if ring.len() < need {
                out.fill([0.0, 0.0]);
                return ResampleStats {
                    drift_ppm: 0.0,
                    xruns_in_block: 0,
                };
            }
            for _ in 0..4 {
                if let Some(s) = ring.pop() {
                    self.shift_in(s);
                }
            }
            self.frac = 0.0;
            self.smoothed_err_sec = 0.0;
            self.primed = true;
            self.fade_gain = 0.0; // smooth fade-in over first ~64 frames
        }

        // Extreme overrun protection (e.g. OS sleep/wake or driver stall): trim back to target
        // cleanly so latency never permanently snowballs.
        let mut fill = ring.len();
        if fill > self.max_fill_before_trim {
            let excess = fill.saturating_sub(self.target_fill as usize);
            ring.skip(excess);
            fill = ring.len();
            self.smoothed_err_sec = 0.0;
            self.fade_gain = 0.0; // brief anti-click re-ramp
            xruns += 1;
        }

        // Critically-damped, sample-rate- & block-size-independent PI clock-drift loop:
        //   de/dt = -skew, where `e = (fill_mid - target_fill) / src_rate` (seconds).
        // Choosing ω = 0.9 rad/s, ζ = 1.15 gives Kp = 2*ζ*ω ≈ 2.07, Ki = ω² ≈ 0.81:
        // settles in ~2-3 s with zero overshoot and completely inaudible pitch adjustment.
        let dt = out.len() as f64 / self.dst_rate;
        let block_src = out.len() as f64 * self.nominal_ratio;
        let fill_mid = fill as f64 - 0.5 * block_src;
        let err_sec = (fill_mid - self.target_fill) / self.src_rate;

        // Fast low-pass filter (fc ≈ 3 Hz, well above ω = 0.9 rad/s) to reject packet sawtooth jitter.
        let lp_alpha = (dt / (dt + 0.05)).clamp(0.01, 0.5);
        self.smoothed_err_sec += lp_alpha * (err_sec - self.smoothed_err_sec);

        const OMEGA: f64 = 0.9;
        const ZETA: f64 = 1.15;
        const KP: f64 = 2.0 * ZETA * OMEGA;
        const KI: f64 = OMEGA * OMEGA;
        const MAX_SKEW: f64 = 0.005; // +/- 0.5% (+/- 5000 ppm, < 9 cents worst-case)

        self.integral_skew =
            (self.integral_skew + KI * self.smoothed_err_sec * dt).clamp(-MAX_SKEW * 0.5, MAX_SKEW * 0.5);
        let desired_skew = (KP * self.smoothed_err_sec + self.integral_skew).clamp(-MAX_SKEW, MAX_SKEW);
        // Gentle slew smoothing so skew updates are continuous.
        let slew_alpha = (dt / (dt + 0.02)).clamp(0.05, 0.5);
        self.current_skew += slew_alpha * (desired_skew - self.current_skew);

        let step = self.nominal_ratio * (1.0 + self.current_skew);

        let mut underran_this_block = false;
        for frame in out.iter_mut() {
            while self.frac >= 1.0 {
                if let Some(next) = ring.pop() {
                    self.shift_in(next);
                    self.frac -= 1.0;
                } else {
                    underran_this_block = true;
                    break;
                }
            }

            if underran_this_block {
                // Soft decay to zero on underrun rather than harsh discontinuity click.
                self.fade_gain = (self.fade_gain - 0.03).max(0.0);
                let last = self.h[2];
                *frame = [last[0] * self.fade_gain, last[1] * self.fade_gain];
            } else {
                let t = self.frac as f32;
                let l = Self::catmull_rom(self.h[0][0], self.h[1][0], self.h[2][0], self.h[3][0], t);
                let r = Self::catmull_rom(self.h[0][1], self.h[1][1], self.h[2][1], self.h[3][1], t);

                // Smooth fade-in after initial prime or xrun recovery (~64 frames = 1.3 ms).
                if self.fade_gain < 1.0 {
                    self.fade_gain = (self.fade_gain + (1.0 / 64.0)).min(1.0);
                }
                *frame = [l * self.fade_gain, r * self.fade_gain];
                self.frac += step;
            }
        }

        if underran_this_block {
            xruns += 1;
            // Self-heal: gently add +1 ms (48 frames) of cushion on an underrun (bounded) so
            // jittery USB controllers auto-stabilize into permanently clean playback.
            self.target_fill = (self.target_fill + 48.0).min(self.max_target_fill);
            // Re-prime once the ring catches up a bit so we don't chatter on the empty edge.
            if ring.len() < (self.target_fill as usize / 2).max(16) {
                self.primed = false;
                self.fade_gain = 0.0;
            }
        }

        ResampleStats {
            drift_ppm: self.drift_ppm(),
            xruns_in_block: xruns,
        }
    }
}
