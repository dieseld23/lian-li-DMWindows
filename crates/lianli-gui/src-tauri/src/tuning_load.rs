//! The CPU load a cooling calibration runs while it measures.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

const LANES: usize = 1024;
const ROUNDS: usize = 16;
const KEEP: f64 = 0.999_9;
const SHARE: f64 = 1e-4;

/// The numbers one worker keeps turning over. They fit the first-level
/// cache, so the work is arithmetic and not waiting for memory.
struct Block {
    a: [f64; LANES],
    b: [f64; LANES],
}

impl Block {
    fn new() -> Self {
        let mut block = Self {
            a: [0.0; LANES],
            b: [0.0; LANES],
        };
        for lane in 0..LANES {
            block.a[lane] = 1.0 + lane as f64 * 1e-3;
            block.b[lane] = 0.5 + lane as f64 * 7e-4;
        }
        block
    }
}

// Multiply-adds with nothing slow between them. Each pair of numbers is
// drawn towards its own mean, so the values stay ordinary numbers however
// long the load runs and every round costs the same.
#[inline(always)]
fn turn<const FUSED: bool>(block: &mut Block) -> f64 {
    let blend = |x: f64, y: f64| {
        if FUSED {
            x.mul_add(KEEP, y * SHARE)
        } else {
            x * KEEP + y * SHARE
        }
    };
    let mut sum = 0.0;
    for _ in 0..ROUNDS {
        for lane in 0..LANES {
            let next = blend(block.a[lane], block.b[lane]);
            block.b[lane] = blend(block.b[lane], next);
            block.a[lane] = next;
            sum += next;
        }
    }
    sum
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "avx2,fma")]
unsafe fn turn_wide(block: &mut Block) -> f64 {
    turn::<true>(block)
}

/// Whether this CPU can run the wide form of the work, which is what heats
/// it the way rendering or encoding does.
fn wide_supported() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}

/// A fixed amount of floating-point work, so every run heats the CPU the same way.
fn kernel(block: &mut Block, wide: bool) -> f64 {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if wide {
        // SAFETY: callers pass `wide` only from `wide_supported`, which
        // checked that this CPU has AVX2 and FMA.
        return unsafe { turn_wide(block) };
    }
    let _ = wide;
    turn::<false>(block)
}

fn resolve_threads(requested: u32) -> u32 {
    if requested == 0 {
        std::thread::available_parallelism().map_or(1, |cores| cores.get() as u32)
    } else {
        requested
    }
}

// The load takes only the processor time nothing else wants, so it cannot
// hold up the app's heartbeat, the daemon, or another monitoring program's
// low-priority reader. Windows may run such threads slowly to save power,
// which would defeat the load, so they are marked as not to be slowed.
fn yield_to_everything() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadInformation, SetThreadPriority, ThreadPowerThrottling,
            THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_IDLE,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE);
        let full_speed = THREAD_POWER_THROTTLING_STATE {
            Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        SetThreadInformation(
            GetCurrentThread(),
            ThreadPowerThrottling,
            std::ptr::from_ref(&full_speed).cast(),
            std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

/// Busy threads that stop and are joined when this is dropped.
pub struct CpuLoad {
    requested: u32,
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
}

impl CpuLoad {
    /// `threads` of zero means every logical core.
    pub fn start(threads: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let wide = wide_supported();
        let workers = (0..resolve_threads(threads))
            .filter_map(|index| {
                let stop = Arc::clone(&stop);
                std::thread::Builder::new()
                    .name(format!("tuning-load-{index}"))
                    .spawn(move || {
                        yield_to_everything();
                        let mut block = Block::new();
                        while !stop.load(Ordering::Relaxed) {
                            std::hint::black_box(kernel(&mut block, wide));
                        }
                    })
                    .ok()
            })
            .collect();
        Self {
            requested: threads,
            stop,
            workers,
        }
    }

    /// The count that was asked for, where zero means every logical core.
    pub fn requested(&self) -> u32 {
        self.requested
    }
}

impl Drop for CpuLoad {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn forms() -> Vec<bool> {
        if wide_supported() {
            vec![false, true]
        } else {
            vec![false]
        }
    }

    #[test]
    fn kernel_is_deterministic() {
        for wide in forms() {
            let (mut first, mut second) = (Block::new(), Block::new());
            let a = (kernel(&mut first, wide), kernel(&mut first, wide));
            let b = (kernel(&mut second, wide), kernel(&mut second, wide));
            assert_eq!(a, b);
            assert!(a.0.is_finite() && a.1.is_finite());
            assert_ne!(a.0, a.1);
        }
    }

    #[test]
    fn the_numbers_stay_ordinary_however_long_the_load_runs() {
        for wide in forms() {
            let mut block = Block::new();
            for _ in 0..5_000 {
                kernel(&mut block, wide);
            }
            let ordinary = |value: &f64| (0.5..=2.1).contains(value);
            assert!(block.a.iter().chain(&block.b).all(ordinary), "wide {wide}");
        }
    }

    #[test]
    fn zero_threads_means_every_logical_core() {
        assert_eq!(
            resolve_threads(0),
            std::thread::available_parallelism().map_or(1, |cores| cores.get() as u32)
        );
        assert_eq!(resolve_threads(8), 8);
    }

    #[test]
    fn cpu_load_stops_on_drop() {
        let load = CpuLoad::start(1);
        assert_eq!(load.requested(), 1);
        std::thread::sleep(Duration::from_millis(50));
        // The worker runs at idle priority, so on a busy machine it can take
        // a while to be scheduled and see the stop flag.
        let dropped = Instant::now();
        drop(load);
        assert!(dropped.elapsed() < Duration::from_secs(15));
    }
}
