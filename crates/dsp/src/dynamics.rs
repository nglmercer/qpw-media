use crate::{clean, frames, AudioFormat, DspError};

/// Detect per-frame peaks across channels so the stereo image stays fixed.
fn peak(frame: &mut [f32]) -> f32 {
    let mut peak = 0_f32;
    for sample in frame {
        *sample = clean(*sample);
        peak = peak.max(sample.abs());
    }
    peak
}

fn threshold(db: f32) -> Result<f32, DspError> {
    if !(-160.0..=0.0).contains(&db) {
        return Err(DspError::InvalidParameter("threshold_db"));
    }
    Ok(10_f32.powf(db / 20.0))
}

fn duration(format: AudioFormat, ms: f32) -> Result<f32, DspError> {
    if !(0.0..=60_000.0).contains(&ms) {
        return Err(DspError::InvalidParameter("duration_ms"));
    }
    Ok(ms * 0.001 * format.sample_rate() as f32)
}

// Weight of the old gain after one frame of an exponential transition.
fn decay(format: AudioFormat, ms: f32) -> Result<f64, DspError> {
    let frames = duration(format, ms)?;
    Ok(if frames == 0.0 {
        0.0
    } else {
        (-1.0 / f64::from(frames)).exp()
    })
}

/// Controls for a linked gate. Threshold is -160 to 0 dBFS. Times range
/// from instantaneous (zero) to 60,000 milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateSettings {
    pub threshold_db: f32,
    pub attack_ms: f32,
    pub hold_ms: f32,
    pub release_ms: f32,
}

/// Peak gate with one-pole opening and closing and a sample-accurate hold.
#[derive(Clone, Debug)]
pub struct NoiseGate {
    format: AudioFormat,
    threshold: f32,
    attack: f64,
    release: f64,
    hold: u32,
    remaining: u32,
    gain: f64,
}

impl NoiseGate {
    /// Prepare a gate in the closed position.
    pub fn new(format: AudioFormat, settings: GateSettings) -> Result<Self, DspError> {
        Ok(Self {
            format,
            threshold: threshold(settings.threshold_db)?,
            attack: decay(format, settings.attack_ms)?,
            release: decay(format, settings.release_ms)?,
            hold: duration(format, settings.hold_ms)? as u32,
            remaining: 0,
            gain: 0.0,
        })
    }

    /// Change settings without interrupting a hold already in progress.
    pub fn configure(&mut self, settings: GateSettings) -> Result<(), DspError> {
        *self = Self {
            remaining: self.remaining,
            gain: self.gain,
            ..Self::new(self.format, settings)?
        };
        Ok(())
    }

    /// Process complete frames in place. Invalid input counts as silence.
    pub fn process(&mut self, samples: &mut [f32]) -> Result<(), DspError> {
        for frame in frames(samples, self.format)? {
            if peak(frame) >= self.threshold {
                self.remaining = self.hold;
                self.gain += (1.0 - self.gain) * (1.0 - self.attack);
            } else if self.remaining == 0 {
                self.gain *= self.release;
            } else {
                self.remaining -= 1;
            }
            for sample in frame {
                *sample *= self.gain as f32;
            }
        }
        Ok(())
    }

    /// Close the gate and clear any remaining hold.
    pub fn reset(&mut self) {
        self.gain = 0.0;
        self.remaining = 0;
    }
}

/// Linked hard-knee peak compressor. Attack and release smooth the gain
/// in the linear domain. No lookahead or additional latency.
#[derive(Clone, Debug)]
pub struct Compressor {
    format: AudioFormat,
    threshold: f32,
    exponent: f32,
    attack: f64,
    release: f64,
    gain: f64,
}

impl Compressor {
    /// Threshold is -160 to 0 dBFS. Ratio is 1:1 to 100:1. Times are
    /// 0 to 60,000 milliseconds, with zero selecting immediate response.
    pub fn new(
        format: AudioFormat,
        threshold_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
    ) -> Result<Self, DspError> {
        if !(1.0..=100.0).contains(&ratio) {
            return Err(DspError::InvalidParameter("ratio"));
        }
        Ok(Self {
            format,
            threshold: threshold(threshold_db)?,
            exponent: 1.0 - ratio.recip(),
            attack: decay(format, attack_ms)?,
            release: decay(format, release_ms)?,
            gain: 1.0,
        })
    }

    /// Infinite ratio with immediate attack and a strict sample peak ceiling.
    /// Inter-sample peaks in a reconstructed waveform may exceed the ceiling.
    pub fn limiter(
        format: AudioFormat,
        ceiling_db: f32,
        release_ms: f32,
    ) -> Result<Self, DspError> {
        Ok(Self {
            exponent: 1.0,
            ..Self::new(format, ceiling_db, 1.0, 0.0, release_ms)?
        })
    }

    /// Apply one shared gain to each frame. Invalid input counts as silence.
    pub fn process(&mut self, samples: &mut [f32]) -> Result<(), DspError> {
        let limiting = self.exponent == 1.0;
        for frame in frames(samples, self.format)? {
            let level = peak(frame);
            let target = if level <= self.threshold {
                1.0
            } else if limiting {
                self.threshold / level
            } else {
                (self.threshold / level).powf(self.exponent)
            };
            let target = f64::from(target);
            let weight = if target < self.gain {
                self.attack
            } else {
                self.release
            };
            self.gain = target + (self.gain - target) * weight;
            for sample in frame {
                *sample *= self.gain as f32;
                if limiting {
                    *sample = sample.clamp(-self.threshold, self.threshold);
                }
            }
        }
        Ok(())
    }

    /// Return to unity gain.
    pub fn reset(&mut self) {
        self.gain = 1.0;
    }
}
