use qpw_effects::{process_guarded, Processor};

enum TestEffect {
    Error,
    Invalid,
    Panic,
    Delayed,
    Normal,
}

impl Processor for TestEffect {
    type Error = ();

    fn process(&mut self, block: &mut [f32], _: u32) -> Result<(), ()> {
        block[0] = 0.5;
        match self {
            Self::Error => return Err(()),
            Self::Invalid => block[1] = f32::NAN,
            Self::Panic => panic!("simulated plugin failure"),
            Self::Normal | Self::Delayed => {}
        }
        Ok(())
    }

    fn set_host_bypass(&mut self, _: bool) -> bool {
        matches!(self, Self::Delayed)
    }

    fn has_failed(&self) -> bool {
        matches!(self, Self::Delayed)
    }

    fn reset(&mut self) {}
}

#[test]
fn failures_restore_the_whole_input() {
    for mut fx in [TestEffect::Error, TestEffect::Invalid, TestEffect::Panic] {
        let mut signal = [1.0, 2.0];
        let mut scratch = [0.0, 0.0, 9.0];
        assert!(!process_guarded(
            &mut fx,
            false,
            &mut signal,
            &mut scratch,
            2
        ));
        assert_eq!(signal, [1.0, 2.0]);
        assert_eq!(scratch[2], 9.0);
    }
}

#[test]
fn bypass_and_short_scratch_preserve_the_block() {
    let mut fx = TestEffect::Normal;
    let mut signal = [1.0, 2.0];
    assert!(!process_guarded(&mut fx, false, &mut signal, &mut [], 2));
    assert!(process_guarded(
        &mut fx,
        true,
        &mut signal,
        &mut [0.0; 2],
        2
    ));
    assert_eq!(signal, [1.0, 2.0]);
    assert!(process_guarded(
        &mut fx,
        false,
        &mut signal,
        &mut [0.0; 2],
        2
    ));
    assert_eq!(signal, [0.5, 2.0]);
}

#[test]
fn aligned_bypass_keeps_valid_audio_during_a_worker_fault() {
    let fx: &mut dyn Processor<Error = ()> = &mut TestEffect::Delayed;
    let mut signal = [1.0, 2.0];
    assert!(!process_guarded(fx, true, &mut signal, &mut [0.0; 2], 2));
    assert_eq!(signal, [0.5, 2.0]);
}
