//! In-place processors for interleaved audio. The host owns configuration,
//! routing, scratch storage and diagnostics. The processor owns its history.

/// A prepared instance, exclusively borrowed by the audio thread.
///
/// All methods must avoid waiting, I/O, allocation and panics. Return a
/// compact error code and build diagnostic text outside the audio callback.
pub trait Processor: Send {
    type Error;

    /// Process a block of complete frames in the prepared channel layout.
    fn process(&mut self, block: &mut [f32], frames: u32) -> Result<(), Self::Error>;

    /// Return true if processing must continue during bypass, for example
    /// to produce a dry signal aligned with an internal delay line.
    fn set_host_bypass(&mut self, _bypassed: bool) -> bool {
        false
    }

    /// Notify the processor which channels are connected, bit zero first.
    fn set_channel_mask(&mut self, _mask: u16) {}

    /// Report degraded operation even if the returned block remains usable.
    fn has_failed(&self) -> bool {
        false
    }

    /// Discard stream history, retaining the prepared configuration.
    fn reset(&mut self);
}

/// Run one processor, using caller-owned scratch to preserve the input.
///
/// Returns false on insufficient scratch, processor error, non-finite output
/// or a caught panic. In each case the block retains its input. A processor
/// reporting [failure](Processor::has_failed) after producing valid samples
/// also returns false, but its audio is preserved for latency compensation.
/// Panic recovery requires an unwinding build and cannot enforce a deadline.
pub fn process_guarded<P: Processor + ?Sized>(
    processor: &mut P,
    bypassed: bool,
    block: &mut [f32],
    scratch: &mut [f32],
    frames: u32,
) -> bool {
    let Some(dry) = scratch.get_mut(..block.len()) else {
        return false;
    };
    dry.copy_from_slice(block);
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let keep_processing = processor.set_host_bypass(bypassed);
        if bypassed && !keep_processing {
            return Some(true);
        }
        processor.process(block, frames).ok()?;
        block
            .iter()
            .all(|s| s.is_finite())
            .then(|| !processor.has_failed())
    }));
    match outcome {
        Ok(Some(healthy)) => healthy,
        _ => {
            block.copy_from_slice(dry);
            false
        }
    }
}
