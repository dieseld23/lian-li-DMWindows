#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

// SysSensor is a singleton.
// It can be used as follows: At the very beginning of daemon start SysSensor::init() is called which initializes the singleton
// After that the CPU usage values get refreshed 3 times per second automatically.
// You can retrieve the stored values at any time by SysSensor::get_cpu_usage();

pub struct SysSensor {
    // list of usage per core (cpu0, cpu1, ...)
    per_core_usage: Arc<Vec<AtomicU32>>,
    last_global_usage: AtomicU32,
}

static INSTANCE: OnceLock<SysSensor> = OnceLock::new();
static MOCK_CORES: OnceLock<Vec<u32>> = OnceLock::new();

impl SysSensor {
    pub fn init() {
        INSTANCE.get_or_init(|| {
            // Let's retrieve the number of CPU cores in the system
            #[cfg(unix)]
            let core_count = std::fs::read_to_string("/proc/cpuinfo")
                .unwrap_or_default()
                .matches("processor")
                .count()
                .max(1);
            #[cfg(windows)]
            let core_count = thread::available_parallelism().map_or(1, usize::from);

            let per_core = Arc::new((0..core_count).map(|_| AtomicU32::new(0)).collect());

            let sensor = Self {
                per_core_usage: per_core,
                last_global_usage: AtomicU32::new(0),
            };

            thread::spawn(Self::worker_loop);
            sensor
        });
    }

    pub fn get_core_usage() -> Vec<u32> {
        if let Some(mock) = MOCK_CORES.get() {
            return mock.clone();
        }
        if let Some(s) = INSTANCE.get() {
            let cores: Vec<u32> = s
                .per_core_usage
                .iter()
                .map(|c| c.load(Ordering::Relaxed))
                .collect();

            cores
        } else {
            vec![]
        }
    }

    pub fn set_mock_cores(values: Vec<u32>) {
        let _ = MOCK_CORES.set(values);
    }

    /// ranges from 0 to 10000 (i.e. multiplied by 100 to be able to have 2 decimal places after the percent value (e.g. 78.67%), so mathematically 4 decimals...)
    /// The CPU's own name for itself, such as "AMD Ryzen 7 9800X3D 8-Core Processor".
    #[cfg(target_arch = "x86_64")]
    pub fn cpu_model() -> Option<String> {
        use std::arch::x86_64::__cpuid;
        if __cpuid(0x8000_0000).eax < 0x8000_0004 {
            return None;
        }
        let bytes: Vec<u8> = (0x8000_0002..=0x8000_0004u32)
            .flat_map(|leaf| {
                let part = __cpuid(leaf);
                [part.eax, part.ebx, part.ecx, part.edx]
            })
            .flat_map(u32::to_le_bytes)
            .take_while(|byte| *byte != 0)
            .collect();
        let name = String::from_utf8_lossy(&bytes).trim().to_owned();
        (!name.is_empty()).then_some(name)
    }

    #[cfg(not(target_arch = "x86_64"))]
    pub fn cpu_model() -> Option<String> {
        None
    }

    pub fn get_cpu_usage() -> u32 {
        if let Some(s) = INSTANCE.get() {
            s.last_global_usage.load(Ordering::Relaxed)
        } else {
            0
        }
    }

    #[cfg(windows)]
    fn worker_loop() {
        let mut last_cores: Vec<(u64, u64)> = Vec::new();
        let mut last_all = (0u64, 0u64);

        loop {
            let start_time = Instant::now();

            let cores = crate::platform::processor_times();
            if last_cores.len() != cores.len() {
                last_cores = vec![(0, 0); cores.len()];
            }
            let all = cores.iter().fold((0u64, 0u64), |sum, core| {
                (sum.0.saturating_add(core.0), sum.1.saturating_add(core.1))
            });
            if let Some(inst) = INSTANCE.get() {
                if let Some(usage) = usage_since(last_all, all) {
                    inst.last_global_usage.store(usage, Ordering::Relaxed);
                }
                for (index, core) in cores.iter().enumerate() {
                    if let (Some(usage), Some(atomic)) = (
                        usage_since(last_cores[index], *core),
                        inst.per_core_usage.get(index),
                    ) {
                        atomic.store(usage, Ordering::Relaxed);
                    }
                }
            }
            last_all = all;
            last_cores = cores;

            thread::sleep(Duration::from_millis(100).saturating_sub(start_time.elapsed()));
        }
    }

    #[cfg(unix)]
    fn worker_loop() {
        // CPU Usage and usage per core calculation.

        let mut stat_file = File::open("/proc/stat").ok();
        let mut buffer = [0u8; 4096];

        // Mem for the previous ticks (global and per core)
        let mut last_stats: Vec<(u64, u64)> = vec![];

        loop {
            let start_time = Instant::now();

            if let Some(ref mut f) = stat_file {
                if let Ok(n) = f.read_at(&mut buffer, 0) {
                    let s = std::str::from_utf8(&buffer[..n]).unwrap_or("");
                    let cpu_lines: Vec<&str> = s.lines().filter(|l| l.starts_with("cpu")).collect();

                    // Initialize last_stats if necessary
                    if last_stats.len() < cpu_lines.len() {
                        last_stats = vec![(0, 0); cpu_lines.len()];
                    }

                    for (i, line) in cpu_lines.iter().enumerate() {
                        let parts: Vec<u64> = line
                            .split_whitespace()
                            .skip(1)
                            .filter_map(|p| p.parse().ok())
                            .collect();

                        let idle =
                            parts.get(3).copied().unwrap_or(0) + parts.get(4).copied().unwrap_or(0);
                        let total: u64 = parts.iter().sum();

                        let (prev_total, prev_idle) = last_stats[i];
                        let total_delta = total.saturating_sub(prev_total);
                        let idle_delta = idle.saturating_sub(prev_idle);
                        last_stats[i] = (total, idle);

                        if total_delta > 0 {
                            let usage = (1.0 - (idle_delta as f32 / total_delta as f32)) * 100.0;
                            let val = (usage * 100.0) as u32;

                            if i == 0 {
                                // Global cpu usage (first line "cpu ")
                                if let Some(inst) = INSTANCE.get() {
                                    inst.last_global_usage.store(val, Ordering::Relaxed);
                                }
                            } else {
                                // Core usage (lines "cpu0", "cpu1", ...)
                                if let Some(inst) = INSTANCE.get() {
                                    if let Some(atomic) = inst.per_core_usage.get(i - 1) {
                                        atomic.store(val, Ordering::Relaxed);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let sleep_dur = Duration::from_millis(100).saturating_sub(start_time.elapsed());

            thread::sleep(sleep_dur);
        }
    }
}

/// Usage in hundredths of a percent between two cumulative (total, idle) samples.
#[cfg(any(windows, test))]
fn usage_since(previous: (u64, u64), current: (u64, u64)) -> Option<u32> {
    let total = current.0.saturating_sub(previous.0);
    if total == 0 {
        return None;
    }
    let idle = current.1.saturating_sub(previous.1).min(total);
    Some(((1.0 - idle as f32 / total as f32) * 10_000.0) as u32)
}

#[cfg(test)]
mod tests {
    use super::usage_since;

    #[test]
    fn usage_is_the_busy_share_of_elapsed_time() {
        assert_eq!(usage_since((1_000, 400), (2_000, 1_150)), Some(2_500));
        assert_eq!(usage_since((1_000, 400), (2_000, 1_400)), Some(0));
        assert_eq!(usage_since((1_000, 400), (2_000, 400)), Some(10_000));
    }

    #[test]
    fn usage_is_unknown_when_no_time_passed_or_counters_reset() {
        assert_eq!(usage_since((1_000, 400), (1_000, 400)), None);
        assert_eq!(usage_since((2_000, 900), (1_000, 400)), None);
    }
}
