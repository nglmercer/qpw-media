/// Frame counts for one call to [`VariableResampler::process`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Converted {
    /// Remove this many leading input frames from the staging buffer.
    pub consumed: usize,
    /// This many leading output frames are valid.
    pub produced: usize,
}

/// Linear interpolation between streams with independent sample clocks.
///
/// Keep a separate converter per stream. Pass any unused input back at the
/// start of the next call. The converter holds only timing state, so short
/// output buffers require no temporary allocation. Apply a correction between
/// calls when a device's actual sample rate differs from its nominal rate.
///
/// ```
/// use qpw_audio::resample::VariableResampler;
///
/// let mut converter = VariableResampler::new(24_000, 48_000, 1);
/// let input = [0.0, 1.0, 0.0];
/// let mut output = [0.0; 2];
/// let first = converter.process(&input, &mut output);
/// assert_eq!(output, [0.0, 0.5]);
/// let second = converter.process(&input[first.consumed..], &mut output);
/// assert_eq!(second.produced, 2);
/// assert_eq!(output, [1.0, 0.5]);
/// ```
#[derive(Debug)]
pub struct VariableResampler {
    width: usize,
    step: f64,
    correction: f64,
    cursor: f64,
}

impl VariableResampler {
    /// Create a converter for equal channel counts at both ends. Use positive
    /// rates and channel counts for live audio. For unconfigured endpoints,
    /// zero channels select mono, a zero output rate selects unity, and a
    /// zero input rate with a positive output rate holds the current sample.
    pub fn new(input_rate: u32, output_rate: u32, channels: u16) -> Self {
        let step = match output_rate {
            0 => 1.0,
            hz => f64::from(input_rate) / f64::from(hz),
        };
        Self {
            width: usize::from(channels).max(1),
            step,
            correction: 0.0,
            cursor: 0.0,
        }
    }

    /// Limit correction to 200 parts per million in either direction.
    /// The argument is a fraction, so +10 ppm is `0.000010` and consumes
    /// input faster. The fractional position survives rate adjustments.
    pub fn set_drift(&mut self, fraction: f64) {
        self.correction = fraction.clamp(-0.0002, 0.0002);
    }

    /// Applied correction in parts per million.
    pub fn drift_ppm(&self) -> f64 {
        self.correction * 1e6
    }

    /// Input frames advanced for each output frame.
    pub fn ratio(&self) -> f64 {
        self.step * (1.0 + self.correction)
    }

    /// True for equal nominal rates with no correction.
    pub fn is_passthrough(&self) -> bool {
        self.step == 1.0 && self.correction == 0.0
    }

    /// Start a new timeline without changing the rate or drift correction.
    pub fn reset(&mut self) {
        self.cursor = 0.0;
    }

    /// Copy whole frames without lookahead for equal clocks. Otherwise call
    /// [`Self::process`]. A copy leaves the interpolation phase unchanged.
    pub fn process_or_copy(&mut self, input: &[f32], output: &mut [f32]) -> Converted {
        if !self.is_passthrough() {
            return self.process(input, output);
        }
        let count = input.len().min(output.len()) / self.width;
        let samples = count * self.width;
        output[..samples].copy_from_slice(&input[..samples]);
        Converted {
            consumed: count,
            produced: count,
        }
    }

    /// Fill as many whole output frames as possible using adjacent input
    /// frames, even at unity ratio. The final input frame needs another
    /// frame of lookahead. Partial frames and unused output are untouched.
    /// Input is raw PCM, so sanitize invalid samples before interpolation.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> Converted {
        let available = input.len() / self.width;
        if available == 0 || output.len() < self.width {
            return Converted::default();
        }

        let step = self.ratio();
        let mut written = 0;
        for frame in output.chunks_exact_mut(self.width) {
            let index = self.cursor as usize;
            if index >= available - 1 {
                break;
            }
            let (a, b) = input[index * self.width..].split_at(self.width);
            let fraction = self.cursor.fract() as f32;
            for ((out, &x), &y) in frame.iter_mut().zip(a).zip(b) {
                *out = x + (y - x) * fraction;
            }
            self.cursor += step;
            written += 1;
        }

        // A large downsampling step may span entire subsequent input blocks.
        // Subtract only frames actually supplied, preserving any extra skip.
        let advance = self.cursor.floor().min(available as f64);
        self.cursor -= advance;
        Converted {
            consumed: advance as usize,
            produced: written,
        }
    }
}
