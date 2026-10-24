//! A process's GPU use from the `GPU Engine` and `GPU Process Memory` performance counters,
//! as Task Manager reads them.

use serde::Serialize;
use windows::{
    Win32::System::Performance::{
        PDH_FMT, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
        PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
        PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    },
    core::{HSTRING, PCWSTR},
};

const PDH_FMT_NOCAP100: u32 = 0x8000;
const MIB: f64 = 1024.0 * 1024.0;

#[derive(Serialize)]
pub struct Usage {
    /// Average utilization of the 3D engines over the window, percent of one engine.
    pub engine_3d_pct: f64,
    pub dedicated_mib: f64,
    pub shared_mib: f64,
}

/// Samples between `start` and `finish`; the engine counter is a rate, so two collections give
/// the average over the window.
pub struct Sampler {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    dedicated: PDH_HCOUNTER,
    shared: PDH_HCOUNTER,
}

impl Sampler {
    pub fn start(pid: u32) -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let add = |path: String| {
                let mut counter = PDH_HCOUNTER::default();
                (PdhAddEnglishCounterW(query, &HSTRING::from(path), 0, &mut counter) == 0)
                    .then_some(counter)
            };
            let sampler = Self {
                query,
                engine: add(format!(r"\GPU Engine(pid_{pid}_*)\Utilization Percentage"))?,
                dedicated: add(format!(r"\GPU Process Memory(pid_{pid}_*)\Dedicated Usage"))?,
                shared: add(format!(r"\GPU Process Memory(pid_{pid}_*)\Shared Usage"))?,
            };
            PdhCollectQueryData(query);
            Some(sampler)
        }
    }

    pub fn finish(self) -> Usage {
        unsafe {
            PdhCollectQueryData(self.query);
        }
        Usage {
            engine_3d_pct: values(self.engine)
                .into_iter()
                .filter(|(name, _)| name.ends_with("engtype_3D"))
                .map(|(_, v)| v)
                .sum(),
            dedicated_mib: values(self.dedicated)
                .into_iter()
                .map(|(_, v)| v)
                .sum::<f64>()
                / MIB,
            shared_mib: values(self.shared).into_iter().map(|(_, v)| v).sum::<f64>() / MIB,
        }
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

fn values(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
    let format = PDH_FMT(PDH_FMT_DOUBLE.0 | PDH_FMT_NOCAP100);
    let (mut size, mut count) = (0u32, 0u32);
    unsafe {
        if PdhGetFormattedCounterArrayW(counter, format, &mut size, &mut count, None)
            != PDH_MORE_DATA
        {
            return Vec::new();
        }
        // The items are followed by their names in the same buffer.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        if PdhGetFormattedCounterArrayW(counter, format, &mut size, &mut count, Some(items)) != 0 {
            return Vec::new();
        }
        (0..count as usize)
            .map(|i| {
                let item = &*items.add(i);
                (
                    item.szName.to_string().unwrap_or_default(),
                    item.FmtValue.Anonymous.doubleValue,
                )
            })
            .collect()
    }
}
