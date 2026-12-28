//! Many-to-many streaming PCM mixer. Configure a matrix between cycles, then
//! call [Matrix::begin], [Matrix::send] per processed branch, and
//! [Matrix::output] per sink. Sample storage is allocated at setup.
//! The host schedules sources and owns devices, effects and meters.

use qpw_audio::{
    dsp::{mix_into, ChannelMap},
    resample::VariableResampler,
    AudioError, AudioFormat,
};

#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub output: usize,
    pub gain: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MixStats {
    pub queued_frames: usize,
    pub input_drops: usize,
    pub output_drops: usize,
    /// Conversion with the largest absolute clock correction on the branch.
    pub ratio: f64,
    pub drift_ppm: f64,
}

struct Bus {
    format: AudioFormat,
    samples: Vec<f32>,
    used: usize,
    correction: f64,
}

struct Path {
    target: Target,
    mapping: ChannelMap,
    clock: VariableResampler,
    pending: Vec<f32>,
    used: usize,
    scratch: Vec<f32>,
}

struct Branch {
    input: AudioFormat,
    paths: Vec<Path>,
}

pub struct Matrix {
    outputs: Vec<Bus>,
    branches: Vec<Branch>,
    max_frames: usize,
}

// Limit one buffer to 64 MiB even with implausible rate ratios.
fn buffer(frames: u128, format: AudioFormat) -> Result<Vec<f32>, AudioError> {
    let size = frames * u128::from(format.channels());
    if size > 16_777_216 {
        return Err(AudioError::InvalidCapacity);
    }
    let mut v = Vec::new();
    v.try_reserve_exact(size as usize)
        .map_err(|_| AudioError::AllocationFailed)?;
    v.resize(size as usize, 0.0);
    Ok(v)
}

impl Matrix {
    pub fn new(max_frames: usize) -> Result<Self, AudioError> {
        if max_frames == 0 || max_frames > 16_777_216 {
            return Err(AudioError::InvalidCapacity);
        }
        Ok(Self {
            max_frames,
            outputs: Vec::new(),
            branches: Vec::new(),
        })
    }

    pub fn add_output(&mut self, format: AudioFormat) -> usize {
        let id = self.outputs.len();
        self.outputs.push(Bus {
            format,
            samples: Vec::new(),
            used: 0,
            correction: 0.0,
        });
        id
    }
    /// Prepare an independently processed branch. Signed gains allow inversion.
    pub fn add_branch(
        &mut self,
        input: AudioFormat,
        targets: &[Target],
    ) -> Result<usize, AudioError> {
        if targets.is_empty() {
            return Err(AudioError::NoOutputs);
        }
        let mut paths = Vec::with_capacity(targets.len());
        for (index, &target) in targets.iter().enumerate() {
            let bus = self
                .outputs
                .get_mut(target.output)
                .ok_or(AudioError::InvalidOutput(target.output))?;
            if targets[..index].iter().any(|t| t.output == target.output) {
                return Err(AudioError::InvalidRoute(index));
            }
            if !target.gain.is_finite() {
                return Err(AudioError::InvalidGain);
            }
            let out = bus.format;
            // Worst case at -20 ppm, plus a frame for the interpolation boundary.
            let frames = (self.max_frames as u128 * u128::from(out.sample_rate()) * 1_000_000)
                .div_ceil(u128::from(input.sample_rate()) * 999_980)
                + 1;
            let scratch = buffer(frames, out)?;
            if scratch.len() > bus.samples.len() {
                bus.samples
                    .try_reserve_exact(scratch.len() - bus.samples.len())
                    .map_err(|_| AudioError::AllocationFailed)?;
                bus.samples.resize(scratch.len(), 0.0);
            }
            paths.push(Path {
                target,
                mapping: ChannelMap::between(input.channels(), out.channels()),
                clock: VariableResampler::new(
                    input.sample_rate(),
                    out.sample_rate(),
                    out.channels(),
                ),
                pending: buffer(self.max_frames as u128 + 2, out)?,
                used: 0,
                scratch,
            });
        }
        let id = self.branches.len();
        self.branches.push(Branch { input, paths });
        Ok(id)
    }

    pub fn begin(&mut self) {
        for bus in &mut self.outputs {
            bus.samples[..bus.used].fill(0.0);
            bus.used = 0;
        }
    }

    /// Apply sink feedback on the following cycle. The nominal operating
    /// point is half full and the maximum speed adjustment is 20 ppm.
    pub fn set_fill(&mut self, output: usize, fill: f64) -> Result<(), AudioError> {
        let bus = self
            .outputs
            .get_mut(output)
            .ok_or(AudioError::InvalidOutput(output))?;
        bus.correction = if fill.is_finite() {
            (fill.clamp(0.0, 1.0) - 0.5) * 0.00004
        } else {
            0.0
        };
        Ok(())
    }

    pub fn output(&self, output: usize) -> Option<&[f32]> {
        self.outputs.get(output).map(|bus| &bus.samples[..bus.used])
    }

    pub fn reset(&mut self, branch: usize) -> Result<(), AudioError> {
        let lane = self
            .branches
            .get_mut(branch)
            .ok_or(AudioError::InvalidRoute(branch))?;
        for path in &mut lane.paths {
            path.used = 0;
            path.clock.reset();
        }
        Ok(())
    }
    pub fn targets(&self, branch: usize) -> impl Iterator<Item = usize> + '_ {
        self.branches
            .get(branch)
            .into_iter()
            .flat_map(|lane| lane.paths.iter().map(|p| p.target.output))
    }
    /// Mix one sanitized, interleaved source block into all its outputs.
    pub fn send(&mut self, branch: usize, pcm: &[f32]) -> Result<MixStats, AudioError> {
        let lane = self
            .branches
            .get_mut(branch)
            .ok_or(AudioError::InvalidRoute(branch))?;
        let channels = usize::from(lane.input.channels());
        if pcm.len() % channels != 0 || pcm.len() / channels > self.max_frames {
            return Err(AudioError::InvalidInputBlock(branch));
        }
        let mut stats = MixStats::default();
        for path in &mut lane.paths {
            let bus = &mut self.outputs[path.target.output];
            path.accumulate(lane.input, pcm, bus, &mut stats);
        }
        Ok(stats)
    }
}

impl Path {
    fn accumulate(
        &mut self,
        source: AudioFormat,
        pcm: &[f32],
        bus: &mut Bus,
        stats: &mut MixStats,
    ) {
        self.clock.set_drift(bus.correction);
        let width = usize::from(bus.format.channels());
        let data = if self.used == 0
            && self.clock.is_passthrough()
            && self.mapping == ChannelMap::Identity
        {
            pcm
        } else {
            let mapped = self.mapping.apply(
                pcm,
                source.channels(),
                &mut self.pending[self.used..],
                bus.format.channels(),
            );
            stats.input_drops += pcm.len() / usize::from(source.channels()) - mapped;
            self.used += mapped * width;
            let converted = self
                .clock
                .process_or_copy(&self.pending[..self.used], &mut self.scratch);
            let read = converted.consumed * width;
            if read < self.used {
                self.pending.copy_within(read..self.used, 0);
            }
            self.used -= read;
            &self.scratch[..converted.produced * width]
        };
        let count = mix_into(data, &mut bus.samples, self.target.gain);
        bus.used = bus.used.max(count);
        stats.output_drops += (data.len() - count) / width;
        stats.queued_frames += self.used / width;
        if self.clock.drift_ppm().abs() >= stats.drift_ppm.abs() {
            stats.ratio = self.clock.ratio();
            stats.drift_ppm = self.clock.drift_ppm();
        }
    }
}

#[cfg(test)]
mod tests;
