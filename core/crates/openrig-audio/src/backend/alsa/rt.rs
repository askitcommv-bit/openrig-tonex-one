//! Real-time scheduling for the audio worker threads, the Linux counterpart of MMCSS "Pro Audio":
//! `SCHED_FIFO`, asked for directly first (works for root, `CAP_SYS_NICE`, or a user with an
//! `rtprio` limit from `/etc/security/limits.d/`), then through rtkit over D-Bus (what PipeWire
//! and JACK clients use on stock desktops, `rtkit` feature). Without either the thread keeps its
//! normal priority: audio still runs, dropouts are just likelier under load, and the streams'
//! status note says how to fix it.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

/// Priority asked for: JACK's long-standing default for audio threads. The direct path is capped
/// by the user's `rtprio` limit, the rtkit path by rtkit's maximum (20 unless configured).
const PRIORITY: i32 = 70;
/// Children of an audio thread (e.g. a helper program) don't inherit real-time scheduling.
const SCHED_RESET_ON_FORK: libc::c_int = 0x4000_0000;

/// What the stream notes say when neither path works. One sentence, no "; " (the router splits
/// notes there).
pub(super) const HINT: &str = "audio threads run without real-time priority, so dropouts are likelier under load \
     (add your user to the audio group with a realtime limit, e.g. \"@audio - rtprio 95\" in \
     /etc/security/limits.d/audio.conf, then log in again, or install rtkit)";

/// How the last real-time request was granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealtimeStatus {
    /// `SCHED_FIFO` set directly (root, `CAP_SYS_NICE` or an `rtprio` limit).
    Direct,
    /// Granted by rtkit.
    Rtkit,
    /// Not granted: the thread runs at normal priority.
    Unavailable,
}

static LAST: AtomicU8 = AtomicU8::new(0);

/// How the most recent audio thread's real-time request went (`None` before the first one).
pub fn realtime_status() -> Option<RealtimeStatus> {
    match LAST.load(Ordering::Relaxed) {
        1 => Some(RealtimeStatus::Direct),
        2 => Some(RealtimeStatus::Rtkit),
        3 => Some(RealtimeStatus::Unavailable),
        _ => None,
    }
}

fn record(status: RealtimeStatus) {
    let v = match status {
        RealtimeStatus::Direct => 1,
        RealtimeStatus::Rtkit => 2,
        RealtimeStatus::Unavailable => 3,
    };
    LAST.store(v, Ordering::Relaxed);
}

/// Real-time scheduling held by the current thread; the previous policy comes back on drop.
/// Create it on the audio thread and drop it there (it is `!Send`).
pub struct RealtimeGuard {
    policy: libc::c_int,
    param: libc::sched_param,
    pub status: RealtimeStatus,
    _not_send: PhantomData<*const ()>,
}

impl RealtimeGuard {
    /// Raises the calling thread to `SCHED_FIFO`, directly or via rtkit; `None` if neither works.
    pub fn acquire() -> Option<RealtimeGuard> {
        // SAFETY: plain queries on the calling thread (pid 0).
        let (policy, param) = unsafe {
            let mut param: libc::sched_param = std::mem::zeroed();
            let policy = libc::sched_getscheduler(0);
            libc::sched_getparam(0, &mut param);
            (policy, param)
        };
        let status = if set_fifo_directly() {
            RealtimeStatus::Direct
        } else if realtime_status() != Some(RealtimeStatus::Unavailable) && rtkit::make_realtime(PRIORITY) {
            // (rtkit is asked until it has refused once: a refusal costs a D-Bus round trip, and
            // an audio thread must start serving its stream at once.)
            RealtimeStatus::Rtkit
        } else {
            record(RealtimeStatus::Unavailable);
            return None;
        };
        record(status);
        Some(RealtimeGuard { policy: policy.max(0), param, status, _not_send: PhantomData })
    }
}

impl Drop for RealtimeGuard {
    fn drop(&mut self) {
        // Lowering to the old policy needs no privilege. SAFETY: calling thread, valid param.
        unsafe {
            libc::sched_setscheduler(0, self.policy, &self.param);
        }
    }
}

/// `SCHED_FIFO` without help: capped at `RLIMIT_RTPRIO` when that limit is what allows it.
fn set_fifo_directly() -> bool {
    // SAFETY: plain libc queries and a scheduling change of the calling thread only.
    unsafe {
        let mut prio = PRIORITY.min(libc::sched_get_priority_max(libc::SCHED_FIFO));
        let mut lim: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_RTPRIO, &mut lim) == 0
            && lim.rlim_cur != libc::RLIM_INFINITY
            && lim.rlim_cur > 0
            && libc::geteuid() != 0
        {
            prio = prio.min(lim.rlim_cur as i32);
        }
        let param = libc::sched_param { sched_priority: prio.max(1) };
        libc::sched_setscheduler(0, libc::SCHED_FIFO | SCHED_RESET_ON_FORK, &param) == 0
    }
}

/// Whether real-time priority will be granted, found once by asking for it on a throwaway
/// thread (exactly what the audio threads will do). Runs at the first stream open, on the
/// opening (worker) thread; costs one D-Bus round trip at most.
pub(super) fn available() -> bool {
    static CHECK: OnceLock<bool> = OnceLock::new();
    *CHECK.get_or_init(|| {
        let granted = std::thread::Builder::new()
            .name("openrig-rt-probe".into())
            .spawn(|| RealtimeGuard::acquire().is_some())
            .ok()
            .and_then(|h| h.join().ok())
            .unwrap_or(false);
        if !granted {
            eprintln!("openrig-audio: {HINT}");
        }
        granted
    })
}

#[cfg(feature = "rtkit")]
mod rtkit {
    use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
    use dbus::blocking::Connection;
    use std::time::Duration;

    const DEST: &str = "org.freedesktop.RealtimeKit1";
    const PATH: &str = "/org/freedesktop/RealtimeKit1";

    /// Asks rtkit to make the calling thread `SCHED_RR` at up to `priority` (rtkit caps it at
    /// its `MaxRealtimePriority`, 20 by default).
    pub(super) fn make_realtime(priority: i32) -> bool {
        let Ok(conn) = Connection::new_system() else { return false };
        let proxy = conn.with_proxy(DEST, PATH, Duration::from_millis(500));
        let max: i32 = proxy.get(DEST, "MaxRealtimePriority").unwrap_or(20);
        let rttime_max: i64 = proxy.get(DEST, "RTTimeUSecMax").unwrap_or(200_000);
        // rtkit only serves processes whose RLIMIT_RTTIME is at or below its maximum (a
        // runaway real-time thread then gets SIGXCPU instead of freezing the machine). Our
        // threads block every period, so they never come near it.
        if !cap_rttime(rttime_max) {
            return false;
        }
        // SAFETY: gettid has no preconditions (via syscall: also works on musl).
        let tid = unsafe { libc::syscall(libc::SYS_gettid) } as u64;
        let prio = priority.min(max).max(1) as u32;
        proxy.method_call::<(), _, _, _>(DEST, "MakeThreadRealtime", (tid, prio)).is_ok()
    }

    fn cap_rttime(max_us: i64) -> bool {
        if max_us <= 0 {
            return false;
        }
        // SAFETY: reads and lowers this process's own limit.
        unsafe {
            let mut lim: libc::rlimit = std::mem::zeroed();
            if libc::getrlimit(libc::RLIMIT_RTTIME, &mut lim) != 0 {
                return false;
            }
            let max = max_us as libc::rlim_t;
            if lim.rlim_max != libc::RLIM_INFINITY && lim.rlim_max <= max && lim.rlim_cur <= max {
                return true;
            }
            lim.rlim_cur = if lim.rlim_cur == libc::RLIM_INFINITY { max } else { lim.rlim_cur.min(max) };
            lim.rlim_max = if lim.rlim_max == libc::RLIM_INFINITY { max } else { lim.rlim_max.min(max) };
            libc::setrlimit(libc::RLIMIT_RTTIME, &lim) == 0
        }
    }
}

#[cfg(not(feature = "rtkit"))]
mod rtkit {
    /// Built without the `rtkit` feature: only the direct path exists.
    pub(super) fn make_realtime(_priority: i32) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> libc::c_int {
        // SAFETY: plain query on the calling thread.
        unsafe { libc::sched_getscheduler(0) & !SCHED_RESET_ON_FORK }
    }

    /// Granted (root, an rtprio limit, rtkit) or not, the thread ends where it began.
    #[test]
    fn guard_restores_the_old_policy_or_reports_why_not() {
        std::thread::spawn(|| {
            let before = policy();
            match RealtimeGuard::acquire() {
                Some(guard) => {
                    assert!(matches!(policy(), libc::SCHED_FIFO | libc::SCHED_RR));
                    assert_ne!(guard.status, RealtimeStatus::Unavailable);
                    drop(guard);
                    assert_eq!(policy(), before);
                }
                None => {
                    assert_eq!(realtime_status(), Some(RealtimeStatus::Unavailable));
                    assert_eq!(policy(), before);
                }
            }
        })
        .join()
        .unwrap();
    }
}
