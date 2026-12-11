/// Hybrid CPU affinity & MMCSS real-time audio scheduling for Windows.
/// Automatically detects Efficiency Cores (E-cores) on hybrid Intel/AMD CPUs
/// via `GetSystemCpuSetInformation` so DSP processing never steals cycles from P-cores.

#[derive(Debug, Clone)]
pub struct AffinityReport {
    pub pinned_to_e_cores: bool,
    pub core_count: usize,
    pub total_logical_cores: usize,
    pub mmcss_registered: bool,
}

#[cfg(windows)]
pub fn configure_dsp_thread(pin_e_cores: bool) -> AffinityReport {
    use windows_sys::Win32::System::SystemInformation::{
        GetSystemCpuSetInformation, SYSTEM_CPU_SET_INFORMATION,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, SetThreadPriority, SetThreadSelectedCpuSets,
        THREAD_PRIORITY_TIME_CRITICAL,
    };

    let mut report = AffinityReport {
        pinned_to_e_cores: false,
        core_count: 0,
        total_logical_cores: 0,
        mmcss_registered: false,
    };

    unsafe {
        // Elevate thread priority for glitch-free 10ms audio frames
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);

        // Register with Windows MMCSS ("Pro Audio") via avrt.dll
        report.mmcss_registered = register_mmcss_pro_audio();

        if !pin_e_cores {
            return report;
        }

        // Query CPU sets to discover EfficiencyClass on hybrid CPUs
        let mut required_len: u32 = 0;
        GetSystemCpuSetInformation(
            std::ptr::null_mut(),
            0,
            &mut required_len,
            GetCurrentProcess(),
            0,
        );
        if required_len == 0 {
            return report;
        }

        let mut buf = vec![0u8; required_len as usize];
        let ok = GetSystemCpuSetInformation(
            buf.as_mut_ptr() as *mut SYSTEM_CPU_SET_INFORMATION,
            required_len,
            &mut required_len,
            GetCurrentProcess(),
            0,
        );
        if ok == 0 {
            return report;
        }

        let mut cpu_sets: Vec<(u32, u8)> = Vec::new();
        let mut offset = 0usize;
        while offset + std::mem::size_of::<SYSTEM_CPU_SET_INFORMATION>() <= required_len as usize {
            let info = &*(buf.as_ptr().add(offset) as *const SYSTEM_CPU_SET_INFORMATION);
            if info.Size == 0 {
                break;
            }
            // Type 0 == CpuSetInformation
            if info.Type == 0 {
                let cs = info.Anonymous.CpuSet;
                cpu_sets.push((cs.Id, cs.EfficiencyClass));
            }
            offset += info.Size as usize;
        }

        report.total_logical_cores = cpu_sets.len();
        if cpu_sets.is_empty() {
            return report;
        }

        let min_eff = cpu_sets.iter().map(|&(_, e)| e).min().unwrap_or(0);
        let max_eff = cpu_sets.iter().map(|&(_, e)| e).max().unwrap_or(0);

        // Only pin to E-cores when the CPU is genuinely hybrid (distinct EfficiencyClasses)
        if max_eff > min_eff {
            let e_core_ids: Vec<u32> = cpu_sets
                .iter()
                .filter(|&&(_, e)| e == min_eff)
                .map(|&(id, _)| id)
                .collect();
            if !e_core_ids.is_empty() {
                let set_ok = SetThreadSelectedCpuSets(
                    GetCurrentThread(),
                    e_core_ids.as_ptr(),
                    e_core_ids.len() as u32,
                );
                if set_ok != 0 {
                    report.pinned_to_e_cores = true;
                    report.core_count = e_core_ids.len();
                }
            }
        }
    }

    report
}

#[cfg(windows)]
pub fn elevate_io_thread() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
    };
    unsafe {
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let _ = register_mmcss_pro_audio();
    }
}

#[cfg(windows)]
unsafe fn register_mmcss_pro_audio() -> bool {
    #[link(name = "avrt")]
    extern "system" {
        fn AvSetMmThreadCharacteristicsW(task_name: *const u16, task_index: *mut u32) -> isize;
    }
    let task: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
    let mut task_index: u32 = 0;
    let handle = AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut task_index);
    handle != 0
}

#[cfg(not(windows))]
pub fn configure_dsp_thread(_pin_e_cores: bool) -> AffinityReport {
    AffinityReport {
        pinned_to_e_cores: false,
        core_count: 0,
        total_logical_cores: 0,
        mmcss_registered: false,
    }
}

#[cfg(not(windows))]
pub fn elevate_io_thread() {}
