//! Windows performance counters (the same source Task Manager and Resource Monitor read).
//! English counter paths, so it works on every display language.

use windows::Win32::System::Performance::{
    PDH_FMT, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW,
    PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue, PdhOpenQueryW,
};
use windows::core::{HSTRING, PCWSTR};

/// double, and don't clip percentages at 100 (CPU performance goes above 100 % with turbo)
const FMT: PDH_FMT = PDH_FMT(0x200 | 0x8000);

pub struct Query {
    q: PDH_HQUERY,
    counters: Vec<(String, PDH_HCOUNTER)>,
}

// The handles are plain kernel-side ids; the query is only ever used from one thread at a time.
unsafe impl Send for Query {}

impl Query {
    pub fn new() -> Option<Query> {
        let mut q = PDH_HQUERY::default();
        (unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut q) } == 0).then_some(Query { q, counters: vec![] })
    }

    /// Add a counter under a key; false if this machine doesn't have it.
    pub fn add(&mut self, key: &str, path: &str) -> bool {
        let mut c = PDH_HCOUNTER::default();
        let ok = unsafe { PdhAddEnglishCounterW(self.q, &HSTRING::from(path), 0, &mut c) } == 0;
        if ok {
            self.counters.push((key.to_string(), c));
        }
        ok
    }

    pub fn collect(&self) -> bool {
        unsafe { PdhCollectQueryData(self.q) == 0 }
    }

    fn counter(&self, key: &str) -> Option<PDH_HCOUNTER> {
        self.counters.iter().find(|(k, _)| k == key).map(|x| x.1)
    }

    pub fn value(&self, key: &str) -> Option<f64> {
        let c = self.counter(key)?;
        let mut v = PDH_FMT_COUNTERVALUE::default();
        let r = unsafe { PdhGetFormattedCounterValue(c, FMT, None, &mut v) };
        (r == 0 && v.CStatus <= 1).then(|| unsafe { v.Anonymous.doubleValue })
    }

    /// All instances of a wildcard counter: (instance name, value).
    pub fn array(&self, key: &str) -> Vec<(String, f64)> {
        let Some(c) = self.counter(key) else { return vec![] };
        let (mut size, mut count) = (0u32, 0u32);
        let r = unsafe { PdhGetFormattedCounterArrayW(c, FMT, &mut size, &mut count, None) };
        if r != PDH_MORE_DATA || size == 0 {
            return vec![];
        }
        // u64 storage keeps the items 8-byte aligned
        let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        let r = unsafe { PdhGetFormattedCounterArrayW(c, FMT, &mut size, &mut count, Some(items)) };
        if r != 0 {
            return vec![];
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let it = unsafe { &*items.add(i) };
            if it.FmtValue.CStatus > 1 {
                continue;
            }
            let name = unsafe { it.szName.to_string() }.unwrap_or_default();
            out.push((name, unsafe { it.FmtValue.Anonymous.doubleValue }));
        }
        out
    }
}

impl Drop for Query {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.q);
        }
    }
}
