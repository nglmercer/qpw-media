use crate::finite_or_zero;

/// Linear levels for one block, including any silence added for a short input.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Meter {
    /// Maximum absolute sample value.
    pub peak: f32,
    /// Root mean square across samples in this block.
    pub rms: f32,
    /// Frames filled with silence because the source ran short.
    pub missing_frames: usize,
}

impl Meter {
    /// Measure a complete block. Non-finite samples count as silence.
    pub fn measure(samples: &[f32]) -> Self {
        let mut levels = Levels::default();
        for &sample in samples {
            levels.push(finite_or_zero(sample));
        }
        levels.finish(samples.len(), 0)
    }

    /// Measure discontiguous or planar data without allocating a contiguous
    /// block. Ignore invalid values, including them in neither level nor
    /// sample count. Return None when no valid reading was received.
    pub fn measure_finite(samples: impl IntoIterator<Item = f32>) -> Option<Self> {
        let mut levels = Levels::default();
        let mut count = 0;
        for sample in samples {
            if sample.is_finite() {
                levels.push(sample);
                count += 1;
            }
        }
        (count > 0).then(|| levels.finish(count, 0))
    }
}

#[derive(Default)]
pub(crate) struct Levels {
    peak: f32,
    energy: f64,
}

impl Levels {
    pub(crate) fn push(&mut self, sample: f32) {
        self.peak = self.peak.max(sample.abs());
        let sample = f64::from(sample);
        self.energy += sample * sample;
    }

    pub(crate) fn finish(self, samples: usize, missing_frames: usize) -> Meter {
        Meter {
            peak: self.peak,
            rms: (self.energy / samples.max(1) as f64).sqrt() as f32,
            missing_frames,
        }
    }
}
