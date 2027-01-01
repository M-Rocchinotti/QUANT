// Windows performance sampling for Pulse: PDH counters, DXGI video memory and NVML.
// PDH counters are sampled on one worker. Never block the UI or the capture thread.
use std::{collections::BTreeMap, ptr::null_mut};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FreeLibrary, HMODULE},
    System::{
        LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        Performance::*,
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{
            ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, OpenProcess,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
    },
};

/// One reading; -1 means the value is not available.
#[derive(Clone)]
pub struct Sample {
    pub cpu: f64,
    pub ram: f64,
    pub disk: f64,
    pub gpu: f64,
    pub vram: f64,
    pub capacity: f64,
    pub temp: f64,
    pub proc_cpu: f64,
    pub io: f64,
    pub proc_gpu: f64,
    pub cpu_name: [u16; 80],
    pub io_name: [u16; 80],
    pub gpu_name: [u16; 80],
}
impl Default for Sample {
    /// All numbers zero and all names empty.
    fn default() -> Self {
        Self {
            cpu: 0.,
            ram: 0.,
            disk: 0.,
            gpu: 0.,
            vram: 0.,
            capacity: 0.,
            temp: 0.,
            proc_cpu: 0.,
            io: 0.,
            proc_gpu: 0.,
            cpu_name: [0; 80],
            io_name: [0; 80],
            gpu_name: [0; 80],
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct Rates {
    gpu: u32,
    memory: u32,
}
type Device = *mut std::ffi::c_void;
// PDH_FMT_NOCAP100, missing from windows-sys: let process counters exceed 100.
const NO_CAP_100: u32 = 0x8000;

/// The NVIDIA library, loaded from System32 only, with the first GPU if there is one.
struct Nvml {
    library: HMODULE,
    device: Device,
    utilization: Option<unsafe extern "system" fn(Device, *mut Rates) -> i32>,
    temperature: Option<unsafe extern "system" fn(Device, u32, *mut u32) -> i32>,
    shutdown: Option<unsafe extern "system" fn() -> i32>,
}
impl Nvml {
    /// Loads and initialises NVML; None without the library.
    fn load() -> Option<Self> {
        let name = wide("nvml.dll");
        let library =
            unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if library.is_null() {
            return None;
        }
        // Each transmute gives an exported function its documented NVML signature.
        macro_rules! proc {
            ($name:literal, $kind:ty) => {
                unsafe {
                    std::mem::transmute::<_, Option<$kind>>(GetProcAddress(
                        library,
                        concat!($name, "\0").as_ptr(),
                    ))
                }
            };
        }
        let init = proc!("nvmlInit_v2", unsafe extern "system" fn() -> i32);
        let get = proc!(
            "nvmlDeviceGetHandleByIndex_v2",
            unsafe extern "system" fn(u32, *mut Device) -> i32
        );
        let mut nv = Self {
            library,
            device: null_mut(),
            utilization: proc!(
                "nvmlDeviceGetUtilizationRates",
                unsafe extern "system" fn(Device, *mut Rates) -> i32
            ),
            temperature: proc!(
                "nvmlDeviceGetTemperature",
                unsafe extern "system" fn(Device, u32, *mut u32) -> i32
            ),
            shutdown: None,
        };
        let close = proc!("nvmlShutdown", unsafe extern "system" fn() -> i32);
        if let (Some(init), Some(get), Some(close), Some(_)) = (init, get, close, nv.temperature)
            && unsafe { init() } == 0
        {
            nv.shutdown = Some(close);
            if unsafe { get(0, &mut nv.device) } != 0 {
                nv.device = null_mut();
            }
        }
        Some(nv)
    }
}
impl Drop for Nvml {
    /// Shuts NVML down if it started, then unloads it.
    fn drop(&mut self) {
        unsafe {
            if let Some(shutdown) = self.shutdown {
                shutdown();
            }
            FreeLibrary(self.library);
        }
    }
}

/// An open PDH query with its counters; a counter that could not be added stays null.
struct Counters {
    query: PDH_HQUERY,
    cpu: PDH_HCOUNTER,
    disk: PDH_HCOUNTER,
    gpu: PDH_HCOUNTER,
    vram: PDH_HCOUNTER,
    process: PDH_HCOUNTER,
    io: PDH_HCOUNTER,
}
impl Counters {
    /// Opens the query, adds the counters and takes the first reading.
    fn open() -> Option<Self> {
        let mut query = null_mut();
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let add = |path: &str| {
            let path = wide(path);
            let mut counter = null_mut();
            if unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) } != 0 {
                counter = null_mut();
            }
            counter
        };
        let counters = Self {
            query,
            cpu: add(r"\Processor(_Total)\% Processor Time"),
            disk: add(r"\PhysicalDisk(_Total)\% Idle Time"),
            gpu: add(r"\GPU Engine(*)\Utilization Percentage"),
            vram: add(r"\GPU Adapter Memory(*)\Dedicated Usage"),
            process: add(r"\Process(*)\% Processor Time"),
            io: add(r"\Process(*)\IO Data Bytes/sec"),
        };
        unsafe { PdhCollectQueryData(query) };
        Some(counters)
    }
}
impl Drop for Counters {
    /// Closing the query frees its counters too.
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// A single percentage, or -1.
fn single(counter: PDH_HCOUNTER) -> f64 {
    let mut value = PDH_FMT_COUNTERVALUE::default();
    if !counter.is_null()
        && unsafe { PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, null_mut(), &mut value) }
            == 0
        && value.CStatus <= 1
    {
        return unsafe { value.Anonymous.doubleValue }.clamp(0., 100.);
    }
    -1.
}

/// Calls `visit` with the name and value of every positive instance of a wildcard counter.
/// Returns whether the counter had any instance. `storage` is reused between calls;
/// the names point into it and only live during the call.
fn each(counter: PDH_HCOUNTER, storage: &mut Vec<u64>, mut visit: impl FnMut(&[u16], f64)) -> bool {
    let (mut bytes, mut count) = (0u32, 0u32);
    let flags = PDH_FMT_DOUBLE | NO_CAP_100;
    if counter.is_null()
        || unsafe {
            PdhGetFormattedCounterArrayW(counter, flags, &mut bytes, &mut count, null_mut())
        } != PDH_MORE_DATA
        || bytes > 32 * 1024 * 1024
    {
        return false;
    }
    // u64 storage keeps the items aligned.
    storage.resize((bytes as usize).div_ceil(8), 0);
    let items = storage.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
    if unsafe { PdhGetFormattedCounterArrayW(counter, flags, &mut bytes, &mut count, items) } != 0 {
        return false;
    }
    // PDH wrote `count` items followed by their names into the buffer.
    let items = unsafe { std::slice::from_raw_parts(items, count as usize) };
    for item in items {
        let value = item.FmtValue;
        let number = unsafe { value.Anonymous.doubleValue };
        if value.CStatus <= 1 && number.is_finite() && number > 0. {
            // A NUL-terminated name inside the same buffer.
            let name = unsafe {
                let mut len = 0;
                while *item.szName.add(len) != 0 {
                    len += 1;
                }
                std::slice::from_raw_parts(item.szName, len)
            };
            visit(name, number);
        }
    }
    count > 0
}

/// Copies a name into a fixed field, cutting it to fit with its terminator.
fn copy_name(label: &mut [u16; 80], name: &[u16]) {
    let len = name.len().min(label.len() - 1);
    label[..len].copy_from_slice(&name[..len]);
    label[len..].fill(0);
}

/// Case-insensitive comparison of ASCII letters, as the C runtime does by default.
fn same_name(a: &[u16], b: &str) -> bool {
    let lower = |c: u16| if (65..=90).contains(&c) { c + 32 } else { c };
    a.iter().map(|&c| lower(c)).eq(b.encode_utf16().map(lower))
}

/// Keeps the busiest process other than the totals.
fn top(name: &[u16], value: f64, best: &mut f64, label: &mut [u16; 80]) {
    if value > *best && !same_name(name, "_Total") && !same_name(name, "Idle") {
        *best = value;
        copy_name(label, name);
    }
}

/// The part of a GPU engine instance name that identifies the engine, without the process.
fn engine_of(name: &[u16]) -> Option<&[u16]> {
    let mark: [u16; 6] = [95, 108, 117, 105, 100, 95]; // "_luid_"
    name.windows(mark.len())
        .position(|w| w == mark)
        .map(|at| &name[at..])
}

/// The process id of a "pid_<n>_..." instance name.
fn pid_of(name: &[u16]) -> Option<u32> {
    let digits = name.strip_prefix(&[112, 105, 100, 95])?; // "pid_"
    Some(
        digits
            .iter()
            .map_while(|&c| char::from_u32(c.into())?.to_digit(10))
            .fold(0u32, |n, d| n.saturating_mul(10).saturating_add(d)),
    )
}

/// The file name of a running process, or "PID n".
fn process_name(pid: u32) -> Vec<u16> {
    let mut path = [0u16; 1024];
    let mut size = path.len() as u32;
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return wide(&format!("PID {pid}"));
    }
    let ok = unsafe { QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut size) };
    unsafe { CloseHandle(process) };
    if ok == 0 {
        return wide(&format!("PID {pid}"));
    }
    let path = &path[..(size as usize).min(path.len())];
    let start = path.iter().rposition(|&c| c == 92).map_or(0, |at| at + 1);
    path[start..].to_vec()
}

/// Dedicated video memory of all hardware adapters, in bytes.
fn video_memory() -> f64 {
    let mut capacity = 0.;
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return capacity;
    };
    let mut index = 0;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
        if let Ok(desc) = unsafe { adapter.GetDesc1() }
            && desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0
        {
            capacity += desc.DedicatedVideoMemory as f64;
        }
        index += 1;
    }
    capacity
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// A sampler that keeps its counters open between readings. It stays on one thread.
pub struct Meter {
    counters: Option<Counters>,
    nvml: Option<Nvml>,
    capacity: f64,
    cores: u32,
    storage: Vec<u64>,
}
impl Meter {
    /// Opens the counters and the GPU library; parts that fail just report -1.
    pub fn new() -> Self {
        let cores = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }.max(1);
        let counters = Counters::open();
        let capacity = video_memory();
        Self {
            counters,
            capacity,
            nvml: Nvml::load(),
            cores,
            storage: Vec::new(),
        }
    }

    /// Takes one reading; rates cover the time since the previous one.
    pub fn read(&mut self) -> Sample {
        let mut s = Sample {
            cpu: -1.,
            disk: -1.,
            gpu: -1.,
            vram: -1.,
            ram: -1.,
            temp: -1.,
            capacity: self.capacity,
            ..Sample::default()
        };
        let mut memory = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if unsafe { GlobalMemoryStatusEx(&mut memory) } != 0 {
            s.ram = memory.dwMemoryLoad.into();
        }
        if let Some(nv) = &self.nvml
            && !nv.device.is_null()
        {
            let mut temp = 0;
            if let Some(temperature) = nv.temperature
                && unsafe { temperature(nv.device, 0, &mut temp) } == 0
                && temp > 0
                && temp < 150
            {
                s.temp = temp.into();
            }
            let mut rates = Rates::default();
            if let Some(utilization) = nv.utilization
                && unsafe { utilization(nv.device, &mut rates) } == 0
                && rates.gpu <= 100
            {
                s.gpu = rates.gpu.into();
            }
        }
        let Some(c) = &self.counters else {
            return s;
        };
        if unsafe { PdhCollectQueryData(c.query) } != 0 {
            return s;
        }
        s.cpu = single(c.cpu);
        let idle = single(c.disk);
        if idle >= 0. {
            s.disk = 100. - idle;
        }
        let storage = &mut self.storage;
        let mut used = 0.;
        if each(c.vram, storage, |_, x| used += x) {
            s.vram = used;
        }
        let mut engines: BTreeMap<Vec<u16>, f64> = BTreeMap::new();
        let mut top_pid = 0;
        if each(c.gpu, storage, |name, x| {
            let Some(engine) = engine_of(name) else {
                return;
            };
            match engines.get_mut(engine) {
                Some(total) => *total += x,
                None => {
                    engines.insert(engine.to_vec(), x);
                }
            }
            if x > s.proc_gpu
                && let Some(pid) = pid_of(name)
            {
                top_pid = pid;
                s.proc_gpu = x;
            }
        }) {
            if !engines.is_empty() || s.gpu < 0. {
                s.gpu = 0.;
            }
            for &total in engines.values() {
                s.gpu = s.gpu.max(total.min(100.));
            }
            if top_pid != 0 {
                copy_name(&mut s.gpu_name, &process_name(top_pid));
            }
        }
        let cores = f64::from(self.cores);
        each(c.process, storage, |name, x| {
            top(name, x / cores, &mut s.proc_cpu, &mut s.cpu_name)
        });
        each(c.io, storage, |name, x| {
            top(name, x, &mut s.io, &mut s.io_name)
        });
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
    #[test]
    fn instance_names() {
        let name = units("pid_4321_luid_0x0_0x1_phys_0_eng_0_engtype_3D");
        assert_eq!(pid_of(&name), Some(4321));
        assert_eq!(
            engine_of(&name),
            Some(&units("_luid_0x0_0x1_phys_0_eng_0_engtype_3D")[..])
        );
        assert_eq!(pid_of(&units("luid_0x0")), None);
        assert_eq!(engine_of(&units("pid_1")), None);
        let (mut best, mut label) = (0., [0; 80]);
        for name in ["_total", "IDLE"] {
            top(&units(name), 9., &mut best, &mut label);
        }
        assert_eq!(best, 0.);
        top(&units(&"x".repeat(100)), 1., &mut best, &mut label);
        assert_eq!((best, label[78], label[79]), (1., 120, 0));
    }
}
