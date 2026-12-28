use crate::{clean, frames, AudioFormat, DspError};

/// Second-order responses. Cascade peaking bands for a parametric equalizer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    LowPass,
    HighPass,
    /// A boost or cut at the center frequency, in the range ±48 dB.
    Peak {
        gain_db: f32,
    },
}

/// A normalized biquad in transposed direct form II. Double precision keeps
/// the pole positions accurate for low frequencies at high sample rates.
#[derive(Clone, Debug)]
pub struct Biquad {
    format: AudioFormat,
    b: [f64; 3],
    a: [f64; 2],
    delay: Box<[[f64; 2]]>,
}

impl Biquad {
    /// Prepare a band with 0 < frequency < Nyquist and 0.01 ≤ Q ≤ 100.
    pub fn new(format: AudioFormat, response: Filter, hz: f32, q: f32) -> Result<Self, DspError> {
        let rate = f64::from(format.sample_rate());
        if !(hz > 0.0 && f64::from(hz) < rate * 0.5) {
            return Err(DspError::InvalidParameter("frequency"));
        }
        if !(0.01..=100.0).contains(&q) {
            return Err(DspError::InvalidParameter("Q"));
        }
        let angle = std::f64::consts::TAU * f64::from(hz) / rate;
        let (sin, cos) = angle.sin_cos();
        let damping = sin / (2.0 * f64::from(q));
        let middle = -2.0 * cos;
        let (zeros, width) = match response {
            Filter::LowPass => {
                let c = (1.0 - cos) * 0.5;
                ([c, 2.0 * c, c], damping)
            }
            Filter::HighPass => {
                let c = (1.0 + cos) * 0.5;
                ([c, -2.0 * c, c], damping)
            }
            Filter::Peak { gain_db } => {
                if !(-48.0..=48.0).contains(&gain_db) {
                    return Err(DspError::InvalidParameter("gain_db"));
                }
                let root_gain = 10_f64.powf(f64::from(gain_db) / 40.0);
                let spread = damping * root_gain;
                ([1.0 + spread, middle, 1.0 - spread], damping / root_gain)
            }
        };
        let scale = 1.0 + width;
        let a = [middle / scale, (1.0 - width) / scale];
        // Reject frequencies too close to DC or Nyquist for stable poles.
        if a[1].abs() >= 1.0 || a[0].abs() >= 1.0 + a[1] {
            return Err(DspError::InvalidParameter("frequency"));
        }
        Ok(Self {
            format,
            b: zeros.map(|value| value / scale),
            a,
            delay: vec![[0.0; 2]; usize::from(format.channels())].into_boxed_slice(),
        })
    }

    /// Process whole frames with independent channel histories. Invalid
    /// samples enter as zero. Finite output retains floating-point headroom.
    pub fn process(&mut self, samples: &mut [f32]) -> Result<(), DspError> {
        let [b0, b1, b2] = self.b;
        let [a1, a2] = self.a;
        for frame in frames(samples, self.format)? {
            for (sample, [z1, z2]) in frame.iter_mut().zip(&mut self.delay) {
                let x = f64::from(clean(*sample));
                let y = x * b0 + *z1;
                *z1 = x * b1 - y * a1 + *z2;
                *z2 = x * b2 - y * a2;
                *sample = y.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
            }
        }
        Ok(())
    }

    /// Forget previous samples without changing the band.
    pub fn reset(&mut self) {
        self.delay.fill([0.0; 2]);
    }
}
