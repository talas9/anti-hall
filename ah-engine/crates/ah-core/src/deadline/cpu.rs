//! A clock the watchdog can read without asking the stuck thread to cooperate.

/// Worker thread clock and last observed progress sample.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkerCpu {
    #[cfg(target_os = "macos")]
    port: libc::mach_port_t,
    #[cfg(target_os = "linux")]
    clock: Option<libc::clockid_t>,
    /// CPU used since thread creation, at the last published progress beat.
    pub beat_us: Option<u64>,
}

impl WorkerCpu {
    pub(super) fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            // SAFETY: a borrowed send right for this live pthread. No ownership transfer.
            let port = unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) };
            Self { port, beat_us: None }
        }
        #[cfg(target_os = "linux")]
        {
            let mut id = 0;
            // SAFETY: we query our own live thread and pass a writable clock id.
            let ok = unsafe { libc::pthread_getcpuclockid(libc::pthread_self(), &mut id) };
            Self { clock: (ok == 0).then_some(id), beat_us: None }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        Self::default()
    }

    /// User and system CPU in microseconds, or no reading if the worker exited or the clock is unavailable.
    pub fn read_us(&self) -> Option<u64> {
        #[cfg(target_os = "macos")]
        {
            let mut data = std::mem::MaybeUninit::<libc::thread_basic_info>::uninit();
            let mut count = libc::THREAD_BASIC_INFO_COUNT;
            // SAFETY: the flavor, output size in integer_t units and buffer agree. Mach validates the port.
            let rc = unsafe { libc::thread_info(self.port, libc::THREAD_BASIC_INFO as u32, data.as_mut_ptr().cast(), &mut count) };
            if rc != libc::KERN_SUCCESS || count != libc::THREAD_BASIC_INFO_COUNT {
                return None;
            }
            // SAFETY: the kernel reported a full successful THREAD_BASIC_INFO result.
            let data = unsafe { data.assume_init() };
            let us = |t: libc::time_value_t| t.seconds as u64 * 1_000_000 + t.microseconds as u64;
            Some(us(data.user_time) + us(data.system_time))
        }
        #[cfg(target_os = "linux")]
        {
            let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
            // SAFETY: the kernel checks the clock id. ts is a writable timespec.
            let rc = unsafe { libc::clock_gettime(self.clock?, &mut ts) };
            (rc == 0).then(|| ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        None
    }
}
