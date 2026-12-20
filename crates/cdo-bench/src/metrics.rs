// Benchmark-only process metrics. This module is compiled only into the
// `cdo-bench` binary, never into the application binary.
#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::Performance::{
    PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
    PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
    PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
};

pub const SAMPLE_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub elapsed: Duration,
    pub cpu_pct_one_core: f64,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    pub gpu_pct: f64,
    pub gpu_dedicated_bytes: u64,
    pub gpu_shared_bytes: u64,
    pub gpu_available: bool,
}

pub struct Sampler {
    stop: Arc<AtomicBool>,
    samples: Arc<Mutex<Vec<Sample>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Sampler {
    pub fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = stop.clone();
        let samples_thread = samples.clone();
        let handle = thread::Builder::new()
            .name("cdo-bench-metrics".to_owned())
            .spawn(move || sample_loop(stop_thread, samples_thread))
            .ok();

        Self {
            stop,
            samples,
            handle,
        }
    }

    pub fn stop(mut self) -> Vec<Sample> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }

        Arc::try_unwrap(self.samples)
            .ok()
            .and_then(|samples| samples.into_inner().ok())
            .unwrap_or_default()
    }
}

fn sample_loop(stop: Arc<AtomicBool>, samples: Arc<Mutex<Vec<Sample>>>) {
    let start = Instant::now();
    let pid = std::process::id();
    let mut last_wall = Instant::now();
    let mut last_cpu = cpu_time_100ns();

    let mut pdh = PdhSampler::new(pid);
    if let Some(pdh) = pdh.as_mut() {
        pdh.collect();
    }

    thread::sleep(SAMPLE_INTERVAL);

    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        let wall = now.duration_since(last_wall).as_secs_f64();
        let cpu = cpu_time_100ns();
        let cpu_delta = cpu.saturating_sub(last_cpu);
        let cpu_pct_one_core = if wall > 0.0 {
            // FILETIME is in 100 ns units. 100% of one core for one second is
            // 10_000_000 units, so percent = delta / (seconds * 100_000).
            cpu_delta as f64 / (wall * 100_000.0)
        } else {
            0.0
        };

        let memory = memory_snapshot();
        let (working_set_bytes, private_bytes) = (memory.working_set, memory.private_usage);

        let (gpu_pct, gpu_dedicated_bytes, gpu_shared_bytes, gpu_available) =
            if let Some(pdh) = pdh.as_mut() {
                pdh.collect();
                let (util, dedicated, shared) = pdh.read(pid);
                (util, dedicated, shared, true)
            } else {
                (0.0, 0, 0, false)
            };

        if let Ok(mut samples) = samples.lock() {
            samples.push(Sample {
                elapsed: start.elapsed(),
                cpu_pct_one_core,
                working_set_bytes,
                private_bytes,
                gpu_pct,
                gpu_dedicated_bytes,
                gpu_shared_bytes,
                gpu_available,
            });
        }

        last_wall = now;
        last_cpu = cpu;
        thread::sleep(SAMPLE_INTERVAL);
    }
}

/// Current process CPU time (kernel + user) in 100 ns units.
pub fn cpu_time_100ns() -> u64 {
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit = creation;
    let mut kernel = creation;
    let mut user = creation;

    // SAFETY: GetCurrentProcess has no preconditions and returns a pseudo-handle
    // for the current process.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: `process` is a valid pseudo-handle; all four FILETIME pointers
    // point to initialized local storage.
    let ok = unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return 0;
    }

    filetime_to_u64(kernel) + filetime_to_u64(user)
}

fn filetime_to_u64(value: FILETIME) -> u64 {
    ((value.dwHighDateTime as u64) << 32) | value.dwLowDateTime as u64
}

/// Memory counters for the current process, in bytes.
#[derive(Clone, Copy, Debug)]
pub struct MemorySnapshot {
    pub working_set: u64,
    pub peak_working_set: u64,
    pub private_usage: u64,
    pub peak_pagefile_usage: u64,
}

/// Read current and peak memory counters for this process.
pub fn memory_snapshot() -> MemorySnapshot {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };

    // SAFETY: GetCurrentProcess has no preconditions and returns a pseudo-handle
    // for the current process.
    let process = unsafe { GetCurrentProcess() };
    // SAFETY: The pseudo-handle is valid, the buffer is large enough for
    // PROCESS_MEMORY_COUNTERS_EX, and `cb` is set to its size. The cast is the
    // documented way to retrieve the extended structure via this API.
    let ok = unsafe {
        GetProcessMemoryInfo(
            process,
            &mut counters as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            counters.cb,
        )
    };
    if ok == 0 {
        return MemorySnapshot {
            working_set: 0,
            peak_working_set: 0,
            private_usage: 0,
            peak_pagefile_usage: 0,
        };
    }

    MemorySnapshot {
        working_set: counters.WorkingSetSize as u64,
        peak_working_set: counters.PeakWorkingSetSize as u64,
        private_usage: counters.PrivateUsage as u64,
        peak_pagefile_usage: counters.PeakPagefileUsage as u64,
    }
}

struct PdhSampler {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    dedicated: PDH_HCOUNTER,
    shared: PDH_HCOUNTER,
}

impl PdhSampler {
    fn new(pid: u32) -> Option<Self> {
        let mut query = std::ptr::null_mut();
        // SAFETY: `query` is a valid out-pointer; a null data source means a
        // real-time query, as documented by PDH.
        let status = unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) };
        if status != 0 {
            return None;
        }

        let engine = match add_counter(query, r"\GPU Engine(*)\Utilization Percentage") {
            Some(counter) => counter,
            None => {
                // SAFETY: `query` was successfully opened above and is owned
                // by this function on this failure path.
                unsafe { PdhCloseQuery(query) };
                return None;
            }
        };
        let dedicated = match add_counter(query, r"\GPU Process Memory(*)\Dedicated Usage") {
            Some(counter) => counter,
            None => {
                // SAFETY: `query` was successfully opened above and is owned
                // by this function on this failure path.
                unsafe { PdhCloseQuery(query) };
                return None;
            }
        };
        let shared = match add_counter(query, r"\GPU Process Memory(*)\Shared Usage") {
            Some(counter) => counter,
            None => {
                // SAFETY: `query` was successfully opened above and is owned
                // by this function on this failure path.
                unsafe { PdhCloseQuery(query) };
                return None;
            }
        };

        let _ = pid;
        Some(Self {
            query,
            engine,
            dedicated,
            shared,
        })
    }

    fn collect(&mut self) {
        // SAFETY: `query` is a live PDH query owned by `self`.
        unsafe {
            PdhCollectQueryData(self.query);
        }
    }

    fn read(&self, pid: u32) -> (f64, u64, u64) {
        let utilization = sum_matching(self.engine, pid).unwrap_or(0.0);
        let dedicated = sum_matching(self.dedicated, pid).unwrap_or(0.0);
        let shared = sum_matching(self.shared, pid).unwrap_or(0.0);

        (
            utilization,
            dedicated.max(0.0) as u64,
            shared.max(0.0) as u64,
        )
    }
}

impl Drop for PdhSampler {
    fn drop(&mut self) {
        // SAFETY: `self.query` was successfully opened in `new` and is closed
        // exactly once here.
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

fn add_counter(query: PDH_HQUERY, path: &str) -> Option<PDH_HCOUNTER> {
    let wide = to_wide(path);
    let mut counter = std::ptr::null_mut();
    // SAFETY: `query` is live, `wide` is null-terminated, and `counter` is a
    // valid out-pointer.
    let status = unsafe { PdhAddEnglishCounterW(query, wide.as_ptr(), 0, &mut counter) };
    (status == 0).then_some(counter)
}

fn sum_matching(counter: PDH_HCOUNTER, pid: u32) -> Option<f64> {
    let mut size = 0u32;
    let mut count = 0u32;
    // SAFETY: The null buffer is the documented size-query call; `size` and
    // `count` are valid out-pointers.
    let status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &mut size,
            &mut count,
            std::ptr::null_mut(),
        )
    };

    if status != 0 && status != PDH_MORE_DATA {
        return None;
    }
    if count == 0 {
        return Some(0.0);
    }

    // The PDH buffer contains both the item array and the instance-name
    // strings, so its size is larger than `count * size_of(item)`. Allocate
    // the exact byte size reported by the size query, aligned for the item
    // structs by using u64 storage.
    let mut buffer = vec![0u64; (size as usize).div_ceil(std::mem::size_of::<u64>())];
    let mut byte_size = (buffer.len() * std::mem::size_of::<u64>()) as u32;

    // SAFETY: The buffer is large enough for the reported byte size and is
    // aligned to at least 8 bytes, which covers PDH_FMT_COUNTERVALUE_ITEM_W.
    // `count` may be updated and is not read beyond the returned item count.
    let status = unsafe {
        PdhGetFormattedCounterArrayW(
            counter,
            PDH_FMT_DOUBLE,
            &mut byte_size,
            &mut count,
            buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W,
        )
    };
    if status != 0 {
        return None;
    }

    let needle = format!("pid_{pid}_");
    let items = buffer.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W;
    let mut total = 0.0;
    for index in 0..count as usize {
        // SAFETY: PDH reported `count` initialized items in `buffer` and
        // `index` is less than `count`.
        let item_ptr = unsafe { items.add(index) };
        // SAFETY: `item_ptr` points to an initialized item in `buffer`.
        let item = unsafe { &*item_ptr };
        // SAFETY: `item.szName` is null or points to a NUL-terminated UTF-16
        // string owned by the PDH buffer for the duration of this loop.
        let Some(name) = (unsafe { pcwstr_to_string(item.szName) }) else {
            continue;
        };
        if !name.contains(&needle) {
            continue;
        }
        if item.FmtValue.CStatus != PDH_CSTATUS_VALID_DATA
            && item.FmtValue.CStatus != PDH_CSTATUS_NEW_DATA
        {
            continue;
        }
        // SAFETY: The status above guarantees that the union contains a
        // valid double value for PDH_FMT_DOUBLE.
        total += unsafe { item.FmtValue.Anonymous.doubleValue };
    }

    Some(total)
}

/// # Safety
/// `ptr` must be null or point to a null-terminated UTF-16 string.
unsafe fn pcwstr_to_string(ptr: windows_sys::core::PWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }

    let mut len = 0usize;
    while len < 4096 {
        // SAFETY: The caller guarantees a null-terminated UTF-16 string and
        // `len` is within the 4096-unit scan bound.
        let current = unsafe { ptr.add(len) };
        // SAFETY: `current` points inside the caller-provided string.
        if unsafe { *current } == 0 {
            break;
        }
        len += 1;
    }

    // SAFETY: `len` was bounded by the scan above and the caller guarantees
    // that the string has at least `len` valid UTF-16 code units.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    Some(String::from_utf16_lossy(slice))
}

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Synthesize a key chord (press keys in order, release in reverse) for
/// benchmark control of the full application (hide/show overlay, quit).
pub fn send_keys(keys: &[u16]) {
    let key = |vk: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let mut inputs = Vec::with_capacity(keys.len() * 2);
    for &vk in keys {
        inputs.push(key(vk, 0));
    }
    for &vk in keys.iter().rev() {
        inputs.push(key(vk, KEYEVENTF_KEYUP));
    }
    // SAFETY: `inputs` is a valid array of INPUT structs for the duration of
    // the call; SendInput copies the events into the system input queue and
    // does not retain the pointer.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent != inputs.len() as u32 {
        eprintln!("warn: SendInput delivered {sent}/{} events", inputs.len());
    }
}
