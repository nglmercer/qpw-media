use crate::{dsp::ChannelMap, finite_or_zero, meter::Levels, AudioError, AudioFormat, Meter};

/// A link between two endpoints in a [`Router`]. All indices start at zero.
///
/// Multiple routes can read the same source or sum into the same destination.
/// Repeated links contribute once per occurrence, in table order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Route {
    /// Index in the input formats and buffers.
    pub input: usize,
    /// Index in the output formats and buffers.
    pub output: usize,
    /// Optional (source channel, destination channel) pair.
    pub channels: Option<(u16, u16)>,
    /// Finite, non-negative linear multiplier. Values above one amplify.
    pub gain: f32,
    /// Silences the link without changing its gain.
    pub muted: bool,
}

impl Route {
    /// Connect whole endpoints at unity gain. Mono expands to all output
    /// channels, and multichannel input to mono uses the arithmetic mean.
    /// Otherwise channels connect by index up to the smaller channel count.
    pub const fn new(input: usize, output: usize) -> Self {
        Self {
            input,
            output,
            channels: None,
            gain: 1.0,
            muted: false,
        }
    }

    /// Connect just one channel pair, replacing automatic channel mapping.
    pub const fn with_channels(mut self, source: u16, destination: u16) -> Self {
        self.channels = Some((source, destination));
        self
    }

    /// Set the linear gain. The router validates it when installing the route.
    pub const fn with_gain(mut self, gain: f32) -> Self {
        self.gain = gain;
        self
    }
}

fn check_gain(gain: f32) -> Result<(), AudioError> {
    if gain.is_finite() && gain >= 0.0 {
        Ok(())
    } else {
        Err(AudioError::InvalidGain)
    }
}

/// A synchronous, single-rate mixer with one meter per route.
///
/// Configure formats and links outside the audio callback. Processing a block,
/// changing a gain and toggling mute require no allocation or synchronization.
#[derive(Debug)]
pub struct Router {
    inputs: Vec<AudioFormat>,
    outputs: Vec<AudioFormat>,
    routes: Vec<Route>,
    meters: Vec<Meter>,
}

impl Router {
    /// Validate the endpoint formats and install the initial routes.
    /// At least one output is required. All endpoints use the same sample rate.
    pub fn new(
        inputs: &[AudioFormat],
        outputs: &[AudioFormat],
        routes: &[Route],
    ) -> Result<Self, AudioError> {
        let rate = outputs.first().ok_or(AudioError::NoOutputs)?.sample_rate();
        if inputs
            .iter()
            .chain(outputs)
            .any(|f| f.sample_rate() != rate)
        {
            return Err(AudioError::SampleRateMismatch);
        }
        let mut router = Self {
            inputs: inputs.to_vec(),
            outputs: outputs.to_vec(),
            routes: Vec::new(),
            meters: Vec::new(),
        };
        router.set_routes(routes)?;
        Ok(router)
    }

    /// Current links in the order of their meters.
    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    /// Install a new table between blocks. A rejected table leaves the
    /// previous links and controls intact. This operation can allocate.
    pub fn set_routes(&mut self, routes: &[Route]) -> Result<(), AudioError> {
        for route in routes {
            let input = self
                .inputs
                .get(route.input)
                .ok_or(AudioError::InvalidInput(route.input))?;
            let output = self
                .outputs
                .get(route.output)
                .ok_or(AudioError::InvalidOutput(route.output))?;
            if let Some((source, destination)) = route.channels {
                if source >= input.channels() {
                    return Err(AudioError::InvalidChannel(source));
                }
                if destination >= output.channels() {
                    return Err(AudioError::InvalidChannel(destination));
                }
            }
            check_gain(route.gain)?;
        }
        self.routes = routes.to_vec();
        self.meters = vec![Meter::default(); routes.len()];
        Ok(())
    }

    fn route_mut(&mut self, index: usize) -> Result<&mut Route, AudioError> {
        self.routes
            .get_mut(index)
            .ok_or(AudioError::InvalidRoute(index))
    }

    /// Change the link's linear gain for the next block.
    pub fn set_gain(&mut self, index: usize, gain: f32) -> Result<(), AudioError> {
        check_gain(gain)?;
        self.route_mut(index)?.gain = gain;
        Ok(())
    }

    /// Mute or unmute the link for the next block.
    pub fn set_muted(&mut self, index: usize, muted: bool) -> Result<(), AudioError> {
        self.route_mut(index)?.muted = muted;
        Ok(())
    }

    /// Overwrite every output and return one post-gain, pre-mix meter per link.
    /// Channel-specific links meter only their destination channel. Whole
    /// endpoint links meter all output channels, including any silent ones.
    ///
    /// Supply one interleaved buffer per output, all with the same frame count.
    /// Inputs may be shorter by whole frames. Use an empty slice for a missing
    /// input or omit trailing inputs. Missing frames and non-finite samples
    /// contribute silence. A malformed block leaves every output untouched.
    ///
    /// Gains and sums preserve headroom beyond unity, saturating only at the
    /// limits of finite `f32`. Clip or limit as needed at the playback boundary.
    pub fn process(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
    ) -> Result<&[Meter], AudioError> {
        if inputs.len() > self.inputs.len() || outputs.len() != self.outputs.len() {
            return Err(AudioError::BufferCountMismatch);
        }
        let frames = outputs[0].len() / usize::from(self.outputs[0].channels());
        for (i, (buffer, format)) in outputs.iter().zip(&self.outputs).enumerate() {
            let channels = usize::from(format.channels());
            if buffer.len() % channels != 0 || buffer.len() / channels != frames {
                return Err(AudioError::InvalidOutputBlock(i));
            }
        }
        for (i, (buffer, format)) in inputs.iter().zip(&self.inputs).enumerate() {
            let channels = usize::from(format.channels());
            if buffer.len() % channels != 0 || buffer.len() / channels > frames {
                return Err(AudioError::InvalidInputBlock(i));
            }
        }

        for output in &mut *outputs {
            output.fill(0.0);
        }
        for (route, meter) in self.routes.iter().zip(&mut self.meters) {
            *meter = mix(
                route,
                inputs.get(route.input).copied().unwrap_or_default(),
                usize::from(self.inputs[route.input].channels()),
                outputs[route.output],
                usize::from(self.outputs[route.output].channels()),
            );
        }
        Ok(&self.meters)
    }
}

fn mix(
    route: &Route,
    input: &[f32],
    in_channels: usize,
    output: &mut [f32],
    out_channels: usize,
) -> Meter {
    let frames = output.len() / out_channels;
    let missing_frames = frames - input.len() / in_channels;
    if route.muted || route.gain == 0.0 {
        return Meter {
            missing_frames,
            ..Meter::default()
        };
    }

    let mut levels = Levels::default();
    let mut add = |sample: f32, destination: &mut f32| {
        let value = (finite_or_zero(sample) * route.gain).clamp(f32::MIN, f32::MAX);
        levels.push(value);
        *destination = (*destination + value).clamp(f32::MIN, f32::MAX);
    };

    // Use the same channel policy as standalone mapping. Mix directly into
    // the accumulator to avoid allocating or clearing a mapped scratch block.
    let map = ChannelMap::between(in_channels as u16, out_channels as u16);
    for (src, dst) in input
        .chunks_exact(in_channels)
        .zip(output.chunks_exact_mut(out_channels))
    {
        if let Some((from, to)) = route.channels {
            add(src[usize::from(from)], &mut dst[usize::from(to)]);
            continue;
        }
        match map {
            ChannelMap::Replicate => {
                for sample in dst {
                    add(src[0], sample);
                }
            }
            ChannelMap::Fold => {
                let sum: f64 = src.iter().map(|&x| f64::from(finite_or_zero(x))).sum();
                add((sum / in_channels as f64) as f32, &mut dst[0]);
            }
            ChannelMap::Identity | ChannelMap::Positional => {
                for (&sample, destination) in src.iter().zip(dst) {
                    add(sample, destination);
                }
            }
        }
    }
    let samples = if route.channels.is_some() {
        frames
    } else {
        output.len()
    };
    levels.finish(samples, missing_frames)
}
