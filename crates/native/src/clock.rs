//! Read both ends on the same thread. Resolution depends on the system.
use std::time::Duration;

/// Sum of user and kernel CPU time for the calling thread.
#[cfg(target_os = "linux")]
pub fn thread_cpu_time() -> Option<Duration> {
    #[repr(C)]
    #[derive(Default)]
    struct Timespec {
        seconds: i64,
        nanos: i64,
    }
    unsafe extern "C" {
        fn clock_gettime(id: i32, time: *mut Timespec) -> i32;
    }
    const CLOCK_THREAD_CPUTIME_ID: i32 = 3;
    let mut ts = Timespec::default();
    // SAFETY: a writable 64-bit Linux timespec is provided for the entire call.
    if unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut ts) } != 0 {
        return None;
    }
    Some(Duration::new(
        ts.seconds.try_into().ok()?,
        ts.nanos.try_into().ok()?,
    ))
}

/// Sum of user and kernel CPU time for the calling thread.
#[cfg(windows)]
pub fn thread_cpu_time() -> Option<Duration> {
    use std::ffi::c_void;
    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    impl FileTime {
        fn ticks(&self) -> u64 {
            u64::from(self.high) << 32 | u64::from(self.low)
        }
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut c_void;
        fn GetThreadTimes(
            thread: *mut c_void,
            created: *mut FileTime,
            exited: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }
    let mut created = FileTime::default();
    let mut exited = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    // SAFETY: this thread's pseudo-handle needs no release. The four FILETIME
    // outputs are distinct writable objects and are only read after success.
    let ok = unsafe {
        GetThreadTimes(
            GetCurrentThread(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    let ticks = kernel.ticks().checked_add(user.ticks())?;
    Some(Duration::new(
        ticks / 10_000_000,
        ((ticks % 10_000_000) * 100) as u32,
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn thread_counter_is_monotone() {
        let start = super::thread_cpu_time().unwrap();
        assert!(super::thread_cpu_time().unwrap() >= start);
    }
}
