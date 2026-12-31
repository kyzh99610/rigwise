//! Hardware details, read the way CPU-Z / GPU-Z style tools do it but with our own code:
//! CPUID for the processor, the firmware's SMBIOS table for board / BIOS / memory modules,
//! Windows topology APIs for cores and caches, DXGI + NVML for graphics cards. No driver, no admin.

use serde::Serialize;
use std::collections::BTreeMap;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::{clock, nvml, system, util};

// ------------------------------------------------------------------ CPUID

#[allow(unused_unsafe)]
pub(crate) fn cpuid(leaf: u32, sub: u32) -> [u32; 4] {
    #[cfg(target_arch = "x86_64")]
    {
        let r = unsafe { std::arch::x86_64::__cpuid_count(leaf, sub) };
        [r.eax, r.ebx, r.ecx, r.edx]
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = (leaf, sub);
        [0; 4]
    }
}

fn regs_str(regs: &[u32]) -> String {
    let b: Vec<u8> = regs.iter().flat_map(|r| r.to_le_bytes()).collect();
    String::from_utf8_lossy(&b).trim_matches(char::from(0)).trim().to_string()
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Cache {
    pub level: u8,
    /// 数据 | 指令 | 统一
    pub kind: String,
    pub size_kb: u32,
    pub count: u32,
    pub ways: u8,
    pub line: u16,
    /// hybrid CPUs, L1 / L2: "P" or "E" for the core type it belongs to, else ""
    pub core: String,
    /// cores sharing one of them (Raptor Lake's E-core L2: 4), 0 when unknown
    pub shared_by: u32,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Cpu {
    pub name: String,
    /// L3 caches and the cores sharing each: one per CCD on Ryzen, so two on a 7950X3D (96 + 32 MB)
    pub l3: Vec<L3Domain>,
    /// Ryzen X3D: AMD's 3D V-Cache Performance Optimizer (amd3dvcache) and what it depends on
    pub x3d: Option<X3dSched>,
    pub vendor: String,
    pub codename: String,
    pub socket: String,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    pub packages: u32,
    pub cores: u32,
    pub threads: u32,
    /// hybrid CPUs (Intel 12th gen+): performance / efficiency cores
    pub p_cores: u32,
    pub e_cores: u32,
    pub base_mhz: u32,
    pub max_mhz: u32,
    pub bus_mhz: u32,
    /// highest clock measured on a performance / efficiency core (see clock.rs)
    pub p_max_mhz: u32,
    pub e_max_mhz: u32,
    /// the same, highest since RigWise started (`clock::peak`): what the tips judge by
    pub p_peak_mhz: u32,
    pub e_peak_mhz: u32,
    pub measured: Vec<clock::CoreClock>,
    pub caches: Vec<Cache>,
    pub features: Vec<String>,
    pub microcode: String,
    pub virtualization: String,
    /// the CPU supports virtualization but the BIOS has it switched off (for tips.rs; the text above is translated)
    #[serde(skip)]
    pub vt_off_in_bios: bool,
    /// mobile (soldered BGA) processor, see `mobile_cpu`
    pub mobile: bool,
    /// an Intel desktop processor with integrated graphics (`intel_desktop_igpu`) that Windows
    /// doesn't see: switched off in the BIOS, which most boards do by default once a graphics card is
    /// in. 13900KS test PC: its UHD 770 is off (no Intel display device, present or not)
    pub igpu_off: bool,
}

/// Intel desktop Core processors from Skylake to Arrow Lake (CPUID family 6 models 5Eh, 9Eh, A5h, A7h,
/// 97h, B7h, BFh, C6h) that have integrated graphics: every model whose suffix has no F
/// ("i9-13900KS", "i5-12400", "Core Ultra 7 265K" yes; "i7-13700KF", "i5-10400F" no). Mobile chips and
/// other names (Xeon, Pentium) give false.
fn intel_desktop_igpu(name: &str, model: u32, mobile: bool) -> bool {
    if mobile || !name.contains("Core") || !matches!(model, 0x5E | 0x9E | 0xA5 | 0xA7 | 0x97 | 0xB7 | 0xBF | 0xC6) {
        return false;
    }
    name.split_whitespace()
        .map(|w| w.rsplit('-').next().unwrap_or(w))
        .find_map(|w| {
            let digits = w.chars().take_while(|c| c.is_ascii_digit()).count();
            (digits >= 3).then(|| !w[digits..].chars().take_while(|c| c.is_ascii_alphabetic()).any(|c| c.eq_ignore_ascii_case(&'f')))
        })
        .unwrap_or(false)
}

/// Well-known code names (family, model); unknown ones stay empty rather than guessed.
fn codename(vendor: &str, family: u32, model: u32) -> &'static str {
    if vendor.contains("Intel") && family == 6 {
        return match model {
            0x4E | 0x5E => "Skylake",
            0x8E => tk!("Kaby Lake / Coffee Lake / Comet Lake（笔记本）"),
            0x9E => "Kaby Lake / Coffee Lake",
            0xA5 | 0xA6 => "Comet Lake",
            0xA7 => "Rocket Lake",
            0x7D | 0x7E => "Ice Lake",
            0x8C | 0x8D => "Tiger Lake",
            0x97 | 0x9A => "Alder Lake",
            0xBE => "Alder Lake-N",
            0xB7 | 0xBA | 0xBF => "Raptor Lake",
            0xAA | 0xAC => "Meteor Lake",
            0xBD => "Lunar Lake",
            0xC5 | 0xC6 => "Arrow Lake",
            0xCC => "Panther Lake",
            _ => "",
        };
    }
    if vendor.contains("AMD") {
        return match (family, model) {
            (0x17, 0x01) => "Summit Ridge (Zen)",
            (0x17, 0x08) => "Pinnacle Ridge (Zen+)",
            (0x17, 0x11) => "Raven Ridge (Zen)",
            (0x17, 0x18) => "Picasso (Zen+)",
            (0x17, 0x31) => "Castle Peak / Rome (Zen 2)",
            (0x17, 0x60) => "Renoir (Zen 2)",
            (0x17, 0x68) => "Lucienne (Zen 2)",
            (0x17, 0x71) => "Matisse (Zen 2)",
            (0x17, 0x90) => "Van Gogh (Zen 2)",
            (0x17, 0xA0) => "Mendocino (Zen 2)",
            (0x19, 0x21) => "Vermeer (Zen 3)",
            (0x19, 0x50) => "Cezanne (Zen 3)",
            (0x19, 0x44) => "Rembrandt (Zen 3+)",
            (0x19, 0x61) => "Raphael (Zen 4)",
            (0x19, 0x74) | (0x19, 0x75) => "Phoenix (Zen 4)",
            (0x19, 0x78) => "Phoenix 2 (Zen 4)",
            (0x1A, 0x44) => "Granite Ridge (Zen 5)",
            (0x1A, 0x24) => "Strix Point (Zen 5)",
            (0x1A, 0x70) => "Strix Halo (Zen 5)",
            _ => "",
        };
    }
    ""
}

/// A mobile chip that shares its family and model with a desktop one: Dragon Range (Ryzen 7045HX,
/// socket FL1) is Raphael's silicon, family 19h model 61h, so only the socket or the name tells them
/// apart (the BD790i's Ryzen 9 7945HX showed "Raphael"; HWiNFO and the SMU say Dragon Range). Fire
/// Range (Ryzen 9000HX) is Granite Ridge's silicon in the same way.
fn mobile_codename(vendor: &str, family: u32, model: u32, mobile: bool) -> Option<&'static str> {
    match (family, model) {
        (0x19, 0x61) if mobile && vendor.contains("AMD") => Some("Dragon Range (Zen 4)"),
        (0x1A, 0x44) if mobile && vendor.contains("AMD") => Some("Fire Range (Zen 5)"),
        _ => None,
    }
}

fn features(vendor: &str) -> (Vec<String>, bool, bool) {
    let max = cpuid(0, 0)[0];
    let l1 = cpuid(1, 0);
    let l7 = if max >= 7 { cpuid(7, 0) } else { [0; 4] };
    let l71 = if max >= 7 && l7[0] >= 1 { cpuid(7, 1) } else { [0; 4] };
    let ext = cpuid(0x8000_0000, 0)[0];
    let e1 = if ext >= 0x8000_0001 { cpuid(0x8000_0001, 0) } else { [0; 4] };
    let bit = |r: u32, b: u32| r >> b & 1 == 1;
    let mut f = vec![];
    let mut add = |on: bool, n: &str| {
        if on {
            f.push(n.to_string());
        }
    };
    add(bit(l1[3], 23), "MMX");
    add(bit(l1[3], 25), "SSE");
    add(bit(l1[3], 26), "SSE2");
    add(bit(l1[2], 0), "SSE3");
    add(bit(l1[2], 9), "SSSE3");
    add(bit(l1[2], 19), "SSE4.1");
    add(bit(l1[2], 20), "SSE4.2");
    add(bit(e1[2], 6), "SSE4A");
    add(bit(e1[3], 29), "x86-64");
    add(bit(l1[2], 5), "VT-x");
    add(bit(e1[2], 2), "AMD-V");
    add(bit(l1[2], 25), "AES");
    add(bit(l1[2], 1), "PCLMULQDQ");
    add(bit(l7[1], 29), "SHA");
    add(bit(l1[2], 28), "AVX");
    add(bit(l7[1], 5), "AVX2");
    add(bit(l1[2], 12), "FMA3");
    add(bit(l1[2], 29), "F16C");
    add(bit(l7[1], 3), "BMI1");
    add(bit(l7[1], 8), "BMI2");
    add(bit(l7[1], 19), "ADX");
    add(bit(l1[2], 23), "POPCNT");
    add(bit(l1[2], 30), "RDRAND");
    add(bit(l7[1], 18), "RDSEED");
    add(bit(l7[2], 9), "VAES");
    add(bit(l7[2], 8), "GFNI");
    add(bit(l71[0], 4), "AVX-VNNI");
    add(bit(l7[1], 16), "AVX-512F");
    add(bit(l7[1], 30), "AVX-512BW");
    add(bit(l7[1], 31), "AVX-512VL");
    add(bit(l7[2], 11), "AVX-512VNNI");
    add(bit(l71[0], 5), "AVX-512BF16");
    let _ = vendor;
    let hypervisor = bit(l1[2], 31);
    let vt = bit(l1[2], 5) || bit(e1[2], 2);
    (f, hypervisor, vt)
}

fn topology(cpu: &mut Cpu) {
    use windows::Win32::System::SystemInformation::{
        CacheData, CacheInstruction, GetLogicalProcessorInformationEx, RelationAll, RelationCache, RelationProcessorCore,
        RelationProcessorPackage, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    let mut len = 0u32;
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationAll, None, &mut len) };
    if len == 0 {
        return;
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let p = buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
    if unsafe { GetLogicalProcessorInformationEx(RelationAll, Some(p), &mut len) }.is_err() {
        return;
    }
    let base = buf.as_ptr() as *const u8;
    let mut off = 0usize;
    let mut classes: Vec<(u8, u32)> = vec![]; // (efficiency class, threads in that core)
    let mut core_of: std::collections::HashMap<u32, usize> = std::collections::HashMap::new(); // logical processor → core
    let mut cache_lps: Vec<((u8, i32, u32, u8, u16), Vec<u32>)> = vec![];
    // GroupCount is 0 before Windows 11 / Server 2022: then only the first mask is filled
    let lps_of = |masks: &[windows::Win32::System::SystemInformation::GROUP_AFFINITY]| -> Vec<u32> {
        masks.iter().flat_map(|m| (0..64u32).filter(move |b| m.Mask >> b & 1 == 1).map(move |b| m.Group as u32 * 64 + b)).collect()
    };
    while off + 8 <= len as usize {
        let rec = unsafe { &*(base.add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX) };
        if rec.Size == 0 {
            break;
        }
        if rec.Relationship == RelationProcessorCore {
            let pr = unsafe { &rec.Anonymous.Processor };
            let masks = unsafe { std::slice::from_raw_parts(pr.GroupMask.as_ptr(), pr.GroupCount.max(1) as usize) };
            let t: u32 = masks.iter().map(|m| m.Mask.count_ones()).sum();
            for lp in lps_of(masks) {
                core_of.insert(lp, classes.len());
            }
            classes.push((pr.EfficiencyClass, t));
        } else if rec.Relationship == RelationCache {
            let c = unsafe { &rec.Anonymous.Cache };
            let masks = unsafe { std::slice::from_raw_parts(c.Anonymous.GroupMasks.as_ptr(), c.GroupCount.max(1) as usize) };
            cache_lps.push(((c.Level, c.Type.0, c.CacheSize, c.Associativity, c.LineSize), lps_of(masks)));
        } else if rec.Relationship == RelationProcessorPackage {
            cpu.packages += 1;
        }
        off += rec.Size as usize;
    }
    cpu.cores = classes.len() as u32;
    cpu.threads = classes.iter().map(|c| c.1).sum();
    let top = classes.iter().map(|c| c.0).max().unwrap_or(0);
    let hybrid = classes.iter().any(|c| c.0 != top);
    if hybrid {
        cpu.p_cores = classes.iter().filter(|c| c.0 == top).count() as u32;
        cpu.e_cores = cpu.cores - cpu.p_cores;
    }
    // by level, type, then P before E (13900KS: L2 2 MB × 8 on the P-cores, 4 MB × 4 shared by four E-cores each)
    let mut caches: BTreeMap<(u8, i32, u8, u32, u8, u16, u32), u32> = BTreeMap::new();
    for ((level, ty, size, ways, line), lps) in cache_lps {
        let mut cores: Vec<usize> = lps.iter().filter_map(|l| core_of.get(l).copied()).collect();
        cores.sort_unstable();
        cores.dedup();
        let kind = match cores.iter().map(|&i| classes[i].0 == top).collect::<std::collections::BTreeSet<bool>>().into_iter().collect::<Vec<_>>()[..] {
            _ if !hybrid || level >= 3 => 0,
            [true] => 1,
            [false] => 2,
            _ => 0,
        };
        *caches.entry((level, ty, kind, size, ways, line, cores.len() as u32)).or_default() += 1;
    }
    cpu.caches = caches
        .into_iter()
        .map(|((level, ty, kind, size, ways, line, shared_by), count)| Cache {
            level,
            kind: if ty == CacheData.0 { tr!("数据") } else if ty == CacheInstruction.0 { tr!("指令") } else { tr!("统一") },
            size_kb: size / 1024,
            count,
            ways,
            line,
            core: ["", "P", "E"][kind as usize].into(),
            shared_by,
        })
        .collect();
}

/// One L3 cache and the processors that share it: a CCD on Ryzen, the whole chip on most others.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct L3Domain {
    pub size_kb: u32,
    /// logical processors (group × 64 + number, as PDH and clock::Lp number them) and the cores
    pub lps: Vec<u32>,
    pub cores: Vec<u32>,
    /// "0–7"
    pub cores_text: String,
    /// the stacked 3D V-Cache of a Ryzen X3D (the larger L3 when they differ)
    pub vcache: bool,
    /// it is a CCX, one of several in one die, not a CCD (`l3_per_ccx`)
    pub ccx: bool,
}

/// Family and model from CPUID leaf 1's EAX, the extended parts included.
fn family_model(eax: u32) -> (u32, u32) {
    let (base_model, base_family) = (eax >> 4 & 0xF, eax >> 8 & 0xF);
    let family = if base_family == 0xF { base_family + (eax >> 20 & 0xFF) } else { base_family };
    let model = if base_family == 0x6 || base_family == 0xF { ((eax >> 16 & 0xF) << 4) + base_model } else { base_model };
    (family, model)
}

/// AMD processors whose dies hold more than one L3, one per CCX: every Zen to Zen 2 (a Ryzen 7
/// 3700X is one CCD with two 16 MB L3s, a 4700G one chip with two of 4 MB), Strix Point and Krackan
/// (Zen 5 and Zen 5c apart) and the dense server parts. Zen 3 and later desktop dies have one each.
fn l3_per_ccx(family: u32, model: u32) -> bool {
    family == 0x17 || (family == 0x19 && matches!(model, 0xA0..=0xAF)) || (family == 0x1A && matches!(model, 0x10..=0x1F | 0x20..=0x2F | 0x60..=0x6F))
}

/// "0–7, 12, 14–15"
pub fn ranges(v: &[u32]) -> String {
    let mut out: Vec<String> = vec![];
    let mut i = 0;
    while i < v.len() {
        let mut j = i;
        while j + 1 < v.len() && v[j + 1] == v[j] + 1 {
            j += 1;
        }
        out.push(if j > i { format!("{}–{}", v[i], v[j]) } else { v[i].to_string() });
        i = j + 1;
    }
    out.join(", ")
}

/// Mark the 3D V-Cache: on an X3D the L3 of 64 MB or more, the larger one when the CCDs differ.
fn mark_vcache(d: &mut [L3Domain], cpu_name: &str) {
    if !cpu_name.to_uppercase().contains("X3D") {
        return;
    }
    let max = d.iter().map(|x| x.size_kb).max().unwrap_or(0);
    for x in d.iter_mut() {
        x.vcache = x.size_kb == max && x.size_kb >= 64 * 1024;
    }
}

/// L3 caches and which cores share each, ordered by their first core. AMD only: there each one is
/// a CCD or a CCX (`l3_per_ccx`), or the whole chip; elsewhere a second L3 means a second socket, which "CCD" would mislabel.
pub fn l3_domains(cpu_name: &str) -> Vec<L3Domain> {
    use windows::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationCache, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX};
    let l0 = cpuid(0, 0);
    if regs_str(&[l0[1], l0[3], l0[2]]) != "AuthenticAMD" {
        return vec![];
    }
    let mut len = 0u32;
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationCache, None, &mut len) };
    if len == 0 {
        return vec![];
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    let p = buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX;
    if unsafe { GetLogicalProcessorInformationEx(RelationCache, Some(p), &mut len) }.is_err() {
        return vec![];
    }
    let (family, model) = family_model(cpuid(1, 0)[0]);
    let ccx = l3_per_ccx(family, model);
    let core_of: std::collections::HashMap<u32, u32> = clock::logical().into_iter().map(|l| (l.id, l.core)).collect();
    let base = buf.as_ptr() as *const u8;
    let mut off = 0usize;
    let mut out: Vec<L3Domain> = vec![];
    while off + 8 <= len as usize {
        let rec = unsafe { &*(base.add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX) };
        if rec.Size == 0 {
            break;
        }
        let c = unsafe { &rec.Anonymous.Cache };
        if c.Level == 3 {
            // GroupCount is 0 before Windows 11 / Server 2022: then only GroupMask is filled
            let masks = unsafe { std::slice::from_raw_parts(c.Anonymous.GroupMasks.as_ptr(), c.GroupCount.max(1) as usize) };
            let mut lps = vec![];
            for m in masks {
                for b in 0..64u32 {
                    if m.Mask >> b & 1 == 1 {
                        lps.push(m.Group as u32 * 64 + b);
                    }
                }
            }
            let mut cores: Vec<u32> = lps.iter().filter_map(|l| core_of.get(l).copied()).collect();
            cores.sort_unstable();
            cores.dedup();
            out.push(L3Domain { size_kb: c.CacheSize / 1024, cores_text: ranges(&cores), lps, cores, vcache: false, ccx });
        }
        off += rec.Size as usize;
    }
    out.sort_by_key(|d| d.cores.first().copied().unwrap_or(u32::MAX));
    mark_vcache(&mut out, cpu_name);
    out
}

/// AMD's 3D V-Cache Performance Optimizer: which CCD it prefers, and what it needs to spot games.
#[derive(Serialize, Clone, Debug, Default)]
pub struct X3dSched {
    /// the driver is installed and runs for a device (Services\amd3dvcache\Enum Count)
    pub installed: bool,
    pub running: bool,
    /// whole translated sentence: which CCD it prefers normally and under Game Mode
    pub summary: String,
    /// programs with their own preference, one translated sentence each
    pub apps: Vec<String>,
    /// Windows Game Mode on (Settings → Gaming → Game Mode) and Xbox Game Bar installed: the driver
    /// learns that a game runs through them
    pub game_mode: bool,
    pub game_bar: bool,
    /// one CCD (7800X3D, 9800X3D …): every core sits under the stacked cache, so the driver has no
    /// cores to choose between and its preferences change nothing
    pub one_ccd: bool,
}

/// amd3dvcache preference Type: 0 = frequency CCD, 1 = cache CCD
fn x3d_summary(default: Option<u32>, game: Option<u32>) -> String {
    match (default, game) {
        (Some(1), _) => tr!("所有程序都优先用带 3D 缓存的核心"),
        (_, Some(1)) => tr!("平时优先用高频核心，游戏模式下改用带 3D 缓存的核心（AMD 的默认做法）"),
        (Some(0), _) => tr!("平时和游戏模式下都优先用高频核心"),
        _ => String::new(),
    }
}

fn x3d_sched() -> Option<X3dSched> {
    use winreg::enums::HKEY_CURRENT_USER;
    let lm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let svc = lm.open_subkey(r"SYSTEM\CurrentControlSet\Services\amd3dvcache").ok()?;
    let mut x = X3dSched { installed: true, ..Default::default() };
    x.running = svc.open_subkey("Enum").and_then(|k| k.get_value::<u32, _>("Count")).unwrap_or(0) > 0;
    let pref = svc.open_subkey("Preferences").ok();
    let default = pref.as_ref().and_then(|k| k.get_value::<u32, _>("DefaultType").ok());
    let game = pref.as_ref().and_then(|k| k.open_subkey(r"EffectivePowerMode\GameMode").ok()).and_then(|k| k.get_value::<u32, _>("Type").ok());
    x.summary = x3d_summary(default, game);
    if let Some(apps) = pref.as_ref().and_then(|k| k.open_subkey("App").ok()) {
        for name in util::sub_keys(&apps) {
            let Ok(a) = apps.open_subkey(&name) else { continue };
            let exe: String = a.get_value("EndsWith").unwrap_or_else(|_| name.clone());
            match a.get_value::<u32, _>("Type") {
                Ok(1) => x.apps.push(tr!("{exe} 用带 3D 缓存的核心", exe)),
                Ok(0) => x.apps.push(tr!("{exe} 用高频核心", exe)),
                _ => {}
            }
        }
    }
    let cu = RegKey::predef(HKEY_CURRENT_USER);
    // missing value = on (the Windows default)
    x.game_mode = cu.open_subkey(r"Software\Microsoft\GameBar").and_then(|k| k.get_value::<u32, _>("AutoGameModeEnabled")).map(|v| v != 0).unwrap_or(true);
    x.game_bar = cu
        .open_subkey(r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages")
        .map(|k| util::sub_keys(&k).iter().any(|n| n.starts_with("Microsoft.XboxGamingOverlay_")))
        .unwrap_or(true);
    Some(x)
}

/// "核心 0–7 · 96 MB L3（3D V-Cache）"
pub fn l3_text(d: &L3Domain) -> String {
    let (cores, mb) = (&d.cores_text, d.size_kb / 1024);
    if d.vcache {
        tr!("核心 {cores} · {mb} MB L3（3D V-Cache）", cores, mb)
    } else {
        tr!("核心 {cores} · {mb} MB L3", cores, mb)
    }
}

/// The scheduler driver's state in one line for the report.
pub fn x3d_text(x: &X3dSched) -> String {
    if x.one_ccd {
        return tr!("所有核心都带 3D 缓存，没有核心可挑：这个调度驱动只对 7950X3D、9950X3D 这类双 CCD 型号起作用");
    }
    let mut v = vec![];
    if !x.running {
        v.push(tr!("AMD 的 3D V-Cache 调度驱动没有运行"));
    } else if !x.summary.is_empty() {
        v.push(x.summary.clone());
    }
    v.extend(x.apps.iter().cloned());
    v.join(" · ")
}

fn microcode() -> String {
    let k = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0");
    let Ok(k) = k else { return String::new() };
    let Ok(v) = k.get_raw_value("Update Revision") else { return String::new() };
    let b = &v.bytes;
    // 4 bytes on current Windows; older builds stored 8 with the revision in the high half
    let lo = if b.len() >= 4 { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { 0 };
    let hi = if b.len() >= 8 { u32::from_le_bytes([b[4], b[5], b[6], b[7]]) } else { 0 };
    let r = if hi != 0 { hi } else { lo };
    if r != 0 { format!("0x{r:X}") } else { String::new() }
}

/// The processor's brand string from CPUID ("AMD Ryzen 9 7950X3D 16-Core Processor").
pub fn cpu_brand() -> String {
    if cpuid(0x8000_0000, 0)[0] < 0x8000_0004 {
        return String::new();
    }
    let mut r = vec![];
    for l in 0x8000_0002u32..=0x8000_0004 {
        r.extend_from_slice(&cpuid(l, 0));
    }
    regs_str(&r).split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn cpu(sm: &[Sm]) -> Cpu {
    let l0 = cpuid(0, 0);
    let vendor = regs_str(&[l0[1], l0[3], l0[2]]);
    let name = cpu_brand();
    let eax = cpuid(1, 0)[0];
    let stepping = eax & 0xF;
    let (family, model) = family_model(eax);
    let (features, hypervisor, vt) = features(&vendor);
    let mut c = Cpu {
        codename: crate::i18n::t(codename(&vendor, family, model)),
        name,
        vendor,
        family,
        model,
        stepping,
        features,
        microcode: microcode(),
        ..Default::default()
    };
    topology(&mut c);
    c.l3 = l3_domains(&c.name);
    if c.l3.iter().any(|d| d.vcache) {
        // AMD's chipset package installs the driver wherever the BIOS lists its device, one CCD or
        // two: the 9800X3D / ASRock X670E Taichi Carrara runs it (2026-12-20), with a "frequency
        // cores" preference for League of Legends, and the row said games switch to the cache cores
        let one_ccd = c.l3.iter().all(|d| d.vcache);
        c.x3d = x3d_sched().map(|x| X3dSched { one_ccd, ..x });
    }
    // base clock as the firmware reports it; CPUID leaf 16h is rewritten under Hyper-V / VBS
    if let Ok(w) = system::wmi() {
        let rows = system::wmi_rows(&w, "SELECT MaxClockSpeed FROM Win32_Processor");
        c.base_mhz = rows.first().and_then(|r| system::var_str(r.get("MaxClockSpeed")).parse().ok()).unwrap_or(0);
    }
    if l0[0] >= 0x16 && !hypervisor {
        let f = cpuid(0x16, 0);
        if c.base_mhz == 0 {
            c.base_mhz = f[0] & 0xFFFF;
        }
        c.bus_mhz = f[2] & 0xFFFF;
    }
    if let Some(p) = sm.iter().find(|s| s.ty == 4) {
        c.socket = p.st(0x04);
        if c.bus_mhz == 0 {
            c.bus_mhz = p.w(0x12).unwrap_or(0) as u32;
        }
        if c.base_mhz == 0 {
            c.base_mhz = p.w(0x16).unwrap_or(0) as u32;
        }
    }
    // AMD has no CPUID leaf 16h and SMBIOS gives the nominal 100 MHz, but the TSC runs at the base (P0)
    // clock, so a raised reference clock shows up as TSC / base (9700X at 105 MHz: TSC 3990, base 3800)
    if c.vendor == "AuthenticAMD"
        && let Some(bus) = clock::amd_bus(clock::tsc_hz() / 1e6, c.base_mhz as f64).filter(|b| (b - c.bus_mhz as f64).abs() >= 1.0)
    {
        c.bus_mhz = bus.round() as u32;
    }
    c.mobile = mobile_cpu(&c.name, &c.socket);
    if let Some(n) = mobile_codename(&c.vendor, c.family, c.model, c.mobile) {
        c.codename = crate::i18n::t(n);
    }
    c.measured = clock::measure_all(15);
    c.max_mhz = c.measured.iter().map(|m| m.mhz).max().unwrap_or(0);
    c.p_max_mhz = c.measured.iter().filter(|m| m.kind == "P").map(|m| m.mhz).max().unwrap_or(0);
    c.e_max_mhz = c.measured.iter().filter(|m| m.kind == "E").map(|m| m.mhz).max().unwrap_or(0);
    c.p_peak_mhz = clock::peak("P").max(c.p_max_mhz);
    c.e_peak_mhz = clock::peak("E").max(c.e_max_mhz);
    let fw = unsafe {
        windows::Win32::System::Threading::IsProcessorFeaturePresent(windows::Win32::System::Threading::PF_VIRT_FIRMWARE_ENABLED)
    }
    .as_bool();
    c.vt_off_in_bios = !hypervisor && !fw && vt;
    c.virtualization = if hypervisor && memory_integrity() == Some(true) {
        tr!("已开启（Windows 的内存完整性（内核隔离）正在使用）")
    } else if hypervisor {
        // VBS without memory integrity, Hyper-V, WSL 2, the virtual machine platform …
        tr!("已开启（Windows 的虚拟化功能正在使用）")
    } else if fw {
        tr!("已开启")
    } else if vt {
        tr!("CPU 支持，但 BIOS 里没开")
    } else {
        tr!("不支持")
    };
    c
}

/// Memory integrity (hypervisor-protected code integrity, Windows Security's 内核隔离 / Core isolation):
/// CODEINTEGRITY_OPTION_HVCI_KMCI_ENABLED (0x400) in the code integrity options. None when Windows
/// doesn't answer. The 13900KS (2026-12-17): off, while VBS runs with no security service
/// (Win32_DeviceGuard: VirtualizationBasedSecurityStatus 2, SecurityServicesRunning 0); "on" is unchecked.
pub fn memory_integrity() -> Option<bool> {
    crate::procs::code_integrity_options().map(|o| o & 0x400 != 0)
}

/// Mobile processors (soldered, run by the laptop maker's firmware): a BGA or AMD FP / FT / FL socket in
/// SMBIOS, or the model number's suffix (i7-12700H, Ryzen 9 5980HX, Core Ultra 7 258V, i7-1065G7,
/// Ryzen AI 9 HX 370). Desktop suffixes (K, F, T, X, X3D, G, GE …) and plain numbers are not mobile.
pub fn mobile_cpu(name: &str, socket: &str) -> bool {
    let s = socket.trim().to_uppercase();
    if s.contains("BGA") || s.starts_with("FP") || s.starts_with("FT") || s.starts_with("FL1") {
        return true;
    }
    let n = name.to_uppercase();
    // servers' "P" means one socket, not a laptop: EPYC 4565P is Granite Ridge in socket AM5
    if n.contains("EPYC") {
        return false;
    }
    // the 400G series is the desktop one of "Ryzen AI": Ryzen AI 7 450G / 450GE, socket AM5
    let desktop_g = |w: &str| w.strip_suffix("GE").or_else(|| w.strip_suffix('G')).is_some_and(|d| d.len() == 3 && d.bytes().all(|b| b.is_ascii_digit()));
    if n.contains("RYZEN AI") && n.split_whitespace().any(desktop_g) {
        return false;
    }
    if n.contains("RYZEN AI") || n.contains("RYZEN Z") {
        return true;
    }
    for w in n.split_whitespace() {
        let w = w.rsplit('-').next().unwrap_or(w); // "i9-13980HX" → "13980HX"
        let digits = w.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 && w.len() >= 3 && w.starts_with('N') && w[1..].chars().all(|c| c.is_ascii_digit()) {
            return true; // Intel N100 / N200 / N95
        }
        if digits < 3 {
            continue; // "13th", "@", "2.30GHz"
        }
        // only the first model number counts: "Ryzen 7 8700G w/ Radeon 780M" is a desktop chip
        let mut suffix = w[digits..].chars();
        return match suffix.next() {
            Some('H' | 'U' | 'Y' | 'P' | 'M' | 'Q' | 'V') => true,
            Some('G') => suffix.next().is_some_and(|c| c.is_ascii_digit()), // i7-1065G7; Ryzen 5 5600G is desktop
            _ => false,
        };
    }
    false
}

// ------------------------------------------------------------------ laptop or desktop

/// SMBIOS type 3 chassis type (bit 7 is the lock flag): its name (untranslated, for `i18n::t`), and
/// whether it is a portable computer (None: the type says nothing, e.g. Other / Unknown or a value from a newer spec).
fn chassis_kind(t: u8) -> (&'static str, Option<bool>) {
    match t & 0x7F {
        0x03 | 0x04 | 0x05 | 0x0F | 0x10 => (tk!("台式机"), Some(false)),
        0x06 | 0x07 => (tk!("塔式机箱"), Some(false)),
        0x08 => (tk!("便携式电脑"), Some(true)),
        0x09 | 0x0A => (tk!("笔记本"), Some(true)),
        0x0B => (tk!("掌上设备"), Some(true)),
        0x0D => (tk!("一体机"), Some(false)),
        0x0E => (tk!("轻薄笔记本"), Some(true)),
        0x11 | 0x17 | 0x1C => (tk!("服务器"), Some(false)),
        0x18 => (tk!("密封式整机"), Some(false)),
        0x1E => (tk!("平板电脑"), Some(true)),
        0x1F => (tk!("二合一（可翻转）"), Some(true)),
        0x20 => (tk!("二合一（可拆卸）"), Some(true)),
        0x22 => (tk!("嵌入式电脑"), Some(false)),
        0x23 => (tk!("迷你主机"), Some(false)),
        0x24 => (tk!("电脑棒"), Some(false)),
        _ => ("", None),
    }
}

fn chassis_type(sm: &[Sm]) -> u8 {
    sm.iter().find(|s| s.ty == 3).and_then(|s| s.b(0x05)).unwrap_or(0)
}

/// Everything that tells a laptop from a desktop, all read offline.
#[derive(Clone, Debug, Default)]
pub struct FormHints {
    /// SMBIOS type 3 chassis type, 0 when missing
    pub chassis: u8,
    /// a long-term system battery (a UPS reports itself as short-term and doesn't count)
    pub battery: bool,
    /// the firmware has a lid switch
    pub lid: bool,
    /// the ACPI preferred power profile is Mobile or Slate
    pub pm_mobile: bool,
    pub mobile_cpu: bool,
    /// every memory module is a SO-DIMM, soldered, or LPDDR
    pub mobile_memory: bool,
}

/// Laptop or not, and the evidence. The chassis type decides when the firmware fills it in; a
/// "desktop" chassis is overruled only by a lid and a battery together with a mobile platform
/// (laptop firmware that kept AMI's default type 0x03). Without a usable chassis type it takes a lid
/// or a battery plus one more hint, so a desktop on a UPS or a mini PC with a mobile CPU stays a desktop.
pub fn laptop_verdict(h: &FormHints) -> (bool, String) {
    let (name, portable) = chassis_kind(h.chassis);
    let platform = h.mobile_cpu || h.pm_mobile || h.mobile_memory;
    let laptop = match portable {
        Some(true) => true,
        Some(false) => h.lid && h.battery && (h.mobile_cpu || h.pm_mobile),
        None => (h.lid && h.battery) || ((h.lid || h.battery) && platform),
    };
    let mut why = vec![];
    if !name.is_empty() {
        why.push(tr!("SMBIOS 机箱类型：{name}", name = crate::i18n::t(name)));
    }
    for (on, text) in [
        (h.battery, tk!("有内置电池")),
        (h.lid, tk!("有翻盖开关")),
        (h.pm_mobile, tk!("固件电源配置为移动设备")),
        (h.mobile_cpu, tk!("移动版处理器")),
        (h.mobile_memory, tk!("笔记本内存（SO-DIMM / 板载）")),
    ] {
        if on {
            why.push(crate::i18n::t(text));
        }
    }
    (laptop, why.join(&tr!("；")))
}

/// A long-term battery (laptop, tablet; a UPS counts as short-term).
pub fn has_battery() -> bool {
    power_hints().0
}

/// The hardware page's decision (`laptop_verdict`) for code that doesn't need the rest of that read,
/// which measures clocks. Unlike `has_battery` it holds when a UPS calls itself a long-term battery:
/// a desktop's chassis type outweighs a battery alone. Read once.
pub fn is_laptop() -> bool {
    static LAPTOP: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *LAPTOP.get_or_init(|| {
        let sm = smbios();
        let (battery, lid, pm_mobile) = power_hints();
        // type 4: 0x10 processor version (the CPU's name), 0x04 socket
        let mobile_cpu = sm.iter().find(|s| s.ty == 4).is_some_and(|p| mobile_cpu(&p.st(0x10), &p.st(0x04)));
        laptop_verdict(&FormHints { chassis: chassis_type(&sm), battery, lid, pm_mobile, mobile_cpu, mobile_memory: mobile_memory(&memory(&sm).modules) }).0
    })
}

/// What the power manager says the PC can do.
fn power_caps() -> Option<windows::Win32::System::Power::SYSTEM_POWER_CAPABILITIES> {
    use windows::Win32::System::Power::{CallNtPowerInformation, SYSTEM_POWER_CAPABILITIES, SystemPowerCapabilities};
    let mut c = SYSTEM_POWER_CAPABILITIES::default();
    unsafe {
        CallNtPowerInformation(SystemPowerCapabilities, None, 0, Some(&mut c as *mut _ as *mut core::ffi::c_void), std::mem::size_of::<SYSTEM_POWER_CAPABILITIES>() as u32)
    }
    .is_ok()
    .then_some(c)
}

/// (long-term battery, lid switch, ACPI profile Mobile / Slate) from the power manager.
fn power_hints() -> (bool, bool, bool) {
    use windows::Win32::System::Power::{POWER_PLATFORM_ROLE_V2, PlatformRoleMobile, PlatformRoleSlate, PowerDeterminePlatformRoleEx};
    let c = power_caps();
    let role = unsafe { PowerDeterminePlatformRoleEx(POWER_PLATFORM_ROLE_V2) };
    (
        c.is_some_and(|c| c.SystemBatteriesPresent && !c.BatteriesAreShortTerm),
        c.is_some_and(|c| c.LidPresent),
        role == PlatformRoleMobile || role == PlatformRoleSlate,
    )
}

/// Whether the PC sleeps in Modern Standby (S0 low power idle); None = Windows doesn't say.
fn modern_standby() -> Option<bool> {
    power_caps().map(|c| c.AoAc)
}

// ------------------------------------------------------------------ SMBIOS

pub struct Sm {
    pub ty: u8,
    d: Vec<u8>,
    s: Vec<String>,
}

impl Sm {
    fn b(&self, o: usize) -> Option<u8> {
        self.d.get(o).copied()
    }
    fn w(&self, o: usize) -> Option<u16> {
        self.d.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]]))
    }
    fn dw(&self, o: usize) -> Option<u32> {
        self.d.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
    }
    fn qw(&self, o: usize) -> Option<u64> {
        self.d.get(o..o + 8).map(|x| u64::from_le_bytes(x.try_into().unwrap_or([0; 8])))
    }
    fn st(&self, o: usize) -> String {
        match self.b(o) {
            Some(i) if i > 0 => self.s.get(i as usize - 1).map(|s| s.trim().to_string()).unwrap_or_default(),
            _ => String::new(),
        }
    }
}

pub fn parse_smbios(raw: &[u8]) -> Vec<Sm> {
    let mut out = vec![];
    if raw.len() < 8 {
        return out;
    }
    let len = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
    let data = &raw[8..(8 + len).min(raw.len())];
    let mut i = 0;
    while i + 4 <= data.len() {
        let ty = data[i];
        let l = data[i + 1] as usize;
        if l < 4 || i + l > data.len() {
            break;
        }
        let d = data[i..i + l].to_vec();
        let mut j = i + l;
        let mut s = vec![];
        loop {
            if j >= data.len() {
                break;
            }
            let start = j;
            while j < data.len() && data[j] != 0 {
                j += 1;
            }
            if j == start {
                j += 1;
                break;
            }
            s.push(String::from_utf8_lossy(&data[start..j]).to_string());
            j += 1;
        }
        if s.is_empty() {
            j += 1; // no strings: the area is two zero bytes
        }
        out.push(Sm { ty, d, s });
        if ty == 127 {
            break;
        }
        i = j;
    }
    out
}

pub fn smbios() -> Vec<Sm> {
    use windows::Win32::System::SystemInformation::{GetSystemFirmwareTable, RSMB};
    let n = unsafe { GetSystemFirmwareTable(RSMB, 0, None) };
    if n == 0 {
        return vec![];
    }
    let mut buf = vec![0u8; n as usize];
    let got = unsafe { GetSystemFirmwareTable(RSMB, 0, Some(&mut buf)) };
    if got == 0 {
        return vec![];
    }
    parse_smbios(&buf[..(got as usize).min(buf.len())])
}

/// Placeholder strings boards ship with.
fn real(s: String) -> String {
    let l = s.to_lowercase();
    if ["to be filled", "default string", "system product name", "system manufacturer", "not specified", "none", "o.e.m.", "unknown", "0123456789"]
        .iter()
        .any(|p| l.contains(p))
    {
        String::new()
    } else {
        s
    }
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Board {
    pub maker: String,
    pub product: String,
    pub version: String,
    pub system: String,
    pub bios_vendor: String,
    pub bios_version: String,
    pub bios_date: String,
    /// Intel ME / CSME firmware ("16.1.38.2676"), empty when Intel's ME WMI provider isn't there
    pub me_version: String,
    /// AMD's platform firmware the BIOS was built with ("ComboAm5PI 1.3.0.1d"), from the SMBIOS
    /// strings; empty when the firmware doesn't say (Intel boards, many laptops)
    pub agesa: String,
    pub firmware: String,
    pub secure_boot: String,
    pub tpm: String,
    /// memory integrity (内核隔离) on / off, translated; empty when Windows doesn't say
    pub memory_integrity: String,
    pub smbios: String,
    /// stable flags for tips.rs (the texts above are translated)
    #[serde(skip)]
    pub secure_boot_off: bool,
    #[serde(skip)]
    pub tpm_missing: bool,
    /// SMBIOS chassis type ("笔记本", "台式机" …, translated), empty when the firmware leaves it open
    pub chassis: String,
    /// laptop, 2-in-1 or tablet: the maker's own firmware (no tuning options), thin cooling, a battery
    pub laptop: bool,
    /// the evidence for `laptop` (translated)
    pub laptop_why: String,
}

/// What the BIOS check (bios.rs) needs from SMBIOS: type 0 version and date (MM/DD/YYYY),
/// type 1 maker and product, type 2 maker, product and version, the board's revision where a maker
/// fills it in (placeholders like "To be filled by O.E.M." become "").
#[derive(Clone, Debug, Default)]
pub struct FirmwareIds {
    pub bios_version: String,
    pub bios_date: String,
    pub system_maker: String,
    pub system_product: String,
    pub board_maker: String,
    pub board_product: String,
    pub board_version: String,
}

pub fn firmware_ids() -> FirmwareIds {
    let sm = smbios();
    let (bios_version, bios_date) = bios_id(&sm);
    let (system_maker, system_product) = system_id(&sm);
    let (board_maker, board_product, board_version) =
        sm.iter().find(|s| s.ty == 2).map(|x| (real(x.st(0x04)), real(x.st(0x05)), real(x.st(0x06)))).unwrap_or_default();
    FirmwareIds { bios_version, bios_date, system_maker, system_product, board_maker, board_product, board_version }
}

/// SMBIOS baseboard (type 2) manufacturer and product, as the firmware writes them.
pub fn board_id() -> (String, String) {
    smbios().iter().find(|s| s.ty == 2).map(|x| (x.st(0x04), x.st(0x05))).unwrap_or_default()
}

/// SMBIOS system (type 1) manufacturer and product, placeholders ("To be filled by O.E.M.") dropped.
pub fn system_id(sm: &[Sm]) -> (String, String) {
    sm.iter().find(|s| s.ty == 1).map(|x| (real(x.st(0x04)), real(x.st(0x05)))).unwrap_or_default()
}

/// SMBIOS BIOS (type 0) version and release date ("1.A3A", "09/03/2026").
pub fn bios_id(sm: &[Sm]) -> (String, String) {
    sm.iter().find(|s| s.ty == 0).map(|x| (x.st(0x05), x.st(0x08))).unwrap_or_default()
}

/// The AGESA string from any SMBIOS structure: MSI writes "AGESA!V9 ComboAm5PI 1.3.0.1d" into
/// type 40 (Additional Information) on the B850M POWER; others use the OEM strings (type 11).
fn agesa(sm: &[Sm]) -> String {
    sm.iter().flat_map(|x| x.s.iter()).find_map(|s| agesa_text(s)).unwrap_or_default()
}

/// "AGESA!V9 ComboAm5PI 1.3.0.1d" -> "ComboAm5PI 1.3.0.1d": the program name and its version. A word
/// after the version goes: BIOSTAR's X870E VALKYRIE has "AGESA!V9 ComboAM5PI 1.3.0.1b PatchA".
pub(crate) fn agesa_text(s: &str) -> Option<String> {
    let mut t: Vec<&str> = s.split_whitespace().collect();
    if !t.first()?.to_ascii_uppercase().starts_with("AGESA") {
        return None;
    }
    t.remove(0);
    // "AGESA V9 …": the format marker as a word of its own
    let marker = |x: &str| {
        let x = x.trim_start_matches('!');
        x.len() > 1 && x.starts_with(['V', 'v']) && x[1..].chars().all(|c| c.is_ascii_digit())
    };
    if t.first().is_some_and(|x| marker(x)) {
        t.remove(0);
    }
    let version = t.iter().position(|x| x.starts_with(|c: char| c.is_ascii_digit()) && x.contains('.')).filter(|i| *i > 0)?;
    Some(t[..=version].join(" "))
}

fn board(sm: &[Sm], raw_ver: String) -> Board {
    let chassis = chassis_kind(chassis_type(sm)).0;
    let chassis = if chassis.is_empty() { String::new() } else { crate::i18n::t(chassis) };
    let mut b = Board { smbios: raw_ver, chassis, ..Default::default() };
    if let Some(x) = sm.iter().find(|s| s.ty == 0) {
        b.bios_vendor = x.st(0x04);
        b.bios_version = x.st(0x05);
        b.bios_date = x.st(0x08);
    }
    b.agesa = agesa(sm);
    if let Some(x) = sm.iter().find(|s| s.ty == 1) {
        let maker = real(x.st(0x04));
        let product = real(x.st(0x05));
        if !product.is_empty() {
            b.system = format!("{maker} {product}").trim().to_string();
        }
    }
    if let Some(x) = sm.iter().find(|s| s.ty == 2) {
        b.maker = x.st(0x04);
        b.product = x.st(0x05);
        b.version = real(x.st(0x06));
    }
    use windows::Win32::System::SystemInformation::{FIRMWARE_TYPE, FirmwareTypeBios, FirmwareTypeUefi, GetFirmwareType};
    let mut ft = FIRMWARE_TYPE::default();
    b.firmware = if unsafe { GetFirmwareType(&mut ft) }.is_ok() {
        if ft == FirmwareTypeUefi { "UEFI".into() } else if ft == FirmwareTypeBios { tr!("传统 BIOS (Legacy)") } else { String::new() }
    } else {
        String::new()
    };
    let sb = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\SecureBoot\State")
        .and_then(|k| k.get_value::<u32, _>("UEFISecureBootEnabled"));
    (b.secure_boot, b.secure_boot_off) = match sb {
        Ok(1) => (tr!("已开启"), false),
        Ok(_) => (tr!("已关闭"), true),
        Err(_) if b.firmware == "UEFI" => (tr!("已关闭"), true),
        Err(_) => (tr!("不支持"), false),
    };
    b.memory_integrity = match memory_integrity() {
        Some(true) => tr!("已开启"),
        Some(false) => tr!("已关闭"),
        None => String::new(),
    };
    let tpm = system::tpm_name();
    b.tpm_missing = tpm.is_none();
    b.tpm = tpm.unwrap_or_else(|| tr!("没有检测到"));
    b
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Module {
    pub slot: String,
    pub size: u64,
    pub kind: String,
    pub form: String,
    /// SMBIOS type 17 form factor (0x09 DIMM, 0x0D SO-DIMM, 0x0B row of chips = soldered): `form` is
    /// translated, so code compares this
    #[serde(skip)]
    pub form_factor: u8,
    /// rated speed, MT/s
    pub speed: u32,
    /// speed it actually runs at, MT/s
    pub configured: u32,
    pub maker: String,
    pub part: String,
    /// the BIOS copies it from the SPD; used to put SMBIOS slot names on the SPD readings
    pub serial: String,
    pub rank: u8,
    /// configured voltage, millivolts
    pub voltage_mv: u16,
    /// XMP / EXPO speed and CAS latency worked out from the part number (0 / None when unknown)
    pub rated_speed: u32,
    pub rated_cl: Option<u32>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    pub load: u32,
    pub slots: u32,
    pub max_capacity: u64,
    pub modules: Vec<Module>,
    pub channels: String,
    /// the channel count behind `channels`, None when nothing tells it
    #[serde(skip)]
    pub channel_count: Option<u32>,
}

fn mem_kind(t: u8) -> &'static str {
    match t {
        0x12 => "DDR",
        0x13 => "DDR2",
        0x18 => "DDR3",
        0x1A => "DDR4",
        0x1B => "LPDDR",
        0x1C => "LPDDR2",
        0x1D => "LPDDR3",
        0x1E => "LPDDR4",
        0x22 => "DDR5",
        0x23 => "LPDDR5",
        _ => "",
    }
}

/// JEDEC id strings ("80CE", "00CE00000000") of common module makers.
fn mem_maker(s: &str) -> String {
    let t = s.trim();
    let hex = t.len() >= 4 && t.len() <= 16 && t.chars().all(|c| c.is_ascii_hexdigit());
    if !hex {
        return real(t.to_string());
    }
    let u = t.to_uppercase();
    for (code, name) in [
        ("80CE", tk!("Samsung 三星")),
        ("00CE", tk!("Samsung 三星")),
        ("80AD", tk!("SK hynix 海力士")),
        ("00AD", tk!("SK hynix 海力士")),
        ("802C", tk!("Micron 美光")),
        ("002C", tk!("Micron 美光")),
        ("859B", tk!("Crucial 英睿达")),
        ("059B", tk!("Crucial 英睿达")),
        ("029E", tk!("Corsair 海盗船")),
        ("829E", tk!("Corsair 海盗船")),
        ("04CD", tk!("G.Skill 芝奇")),
        ("84CD", tk!("G.Skill 芝奇")),
        ("0198", tk!("Kingston 金士顿")),
        ("8198", tk!("Kingston 金士顿")),
        ("04CB", tk!("ADATA 威刚")),
        ("84CB", tk!("ADATA 威刚")),
        ("04EF", tk!("Team Group 十铨")),
        ("84EF", tk!("Team Group 十铨")),
    ] {
        if u.starts_with(code) {
            return crate::i18n::t(name);
        }
    }
    t.to_string()
}

/// The module maker from its part number, when SMBIOS names none and the number has one brand's
/// own format (`tips::decode_part` reads speed and CL out of it): the ASRock X870E Taichi OCF's BIOS
/// reports "Unknown" for both G.Skill F5-8000J4048G24G sticks (9800X3D, 2026-12-20), whose SPD
/// says G.Skill (JEP106 04 CD), so without PawnIO the hardware page showed no maker.
fn part_maker(part: &str) -> String {
    let p = part.trim().to_uppercase();
    if crate::tips::decode_part(&p).is_none() {
        return String::new();
    }
    let name = if p.starts_with("F4-") || p.starts_with("F5-") {
        tk!("G.Skill 芝奇")
    } else if p.starts_with("KF") || p.starts_with("HX") {
        tk!("Kingston 金士顿")
    } else if p.starts_with("CM") {
        tk!("Corsair 海盗船")
    } else if p.starts_with("BL") || p.starts_with("CP") {
        tk!("Crucial 英睿达")
    } else if p.starts_with("AX4U") || p.starts_with("AX5U") {
        tk!("ADATA 威刚")
    } else {
        return String::new();
    };
    crate::i18n::t(name)
}

fn memory(sm: &[Sm]) -> Memory {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = Memory::default();
    let mut st = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut st) }.is_ok() {
        m.total = st.ullTotalPhys;
        m.used = st.ullTotalPhys - st.ullAvailPhys;
        m.load = st.dwMemoryLoad;
    }
    // as Task Manager counts it (the window then keeps it current, `memory_in_use`)
    refresh_memory(&mut m);
    for a in sm.iter().filter(|s| s.ty == 16) {
        // use 3 = system memory
        if a.b(0x05) != Some(3) {
            continue;
        }
        m.slots += a.w(0x0D).unwrap_or(0) as u32;
        let cap = a.dw(0x07).unwrap_or(0);
        m.max_capacity += if cap == 0x8000_0000 { a.qw(0x0F).unwrap_or(0) } else { cap as u64 * 1024 };
    }
    let mut banks = vec![];
    for d in sm.iter().filter(|s| s.ty == 17) {
        let raw = d.w(0x0C).unwrap_or(0);
        if raw == 0 || raw == 0xFFFF {
            continue; // empty slot
        }
        let size = if raw == 0x7FFF {
            d.dw(0x1C).unwrap_or(0) as u64 * 1048576
        } else if raw & 0x8000 != 0 {
            (raw & 0x7FFF) as u64 * 1024
        } else {
            raw as u64 * 1048576
        };
        let sp = d.w(0x15).unwrap_or(0);
        let speed = if sp == 0xFFFF { d.dw(0x54).unwrap_or(0) } else { sp as u32 };
        let cs = d.w(0x20).unwrap_or(0);
        let configured = if cs == 0xFFFF { d.dw(0x58).unwrap_or(0) } else { cs as u32 };
        banks.push(d.st(0x11));
        m.modules.push(Module {
            slot: d.st(0x10),
            size,
            kind: mem_kind(d.b(0x12).unwrap_or(0)).into(),
            form_factor: d.b(0x0E).unwrap_or(0),
            form: match d.b(0x0E).unwrap_or(0) {
                0x09 => tr!("DIMM 台式机内存条"),
                0x0D => tr!("SO-DIMM 笔记本内存条"),
                0x0B => tr!("板载（焊在主板上）"),
                _ => String::new(),
            },
            speed,
            configured,
            maker: mem_maker(&d.st(0x17)),
            part: d.st(0x1A),
            serial: d.st(0x18),
            rank: d.b(0x1B).unwrap_or(0) & 0x0F,
            voltage_mv: d.w(0x26).unwrap_or(0),
            ..Default::default()
        });
    }
    let locators = m.modules.iter().map(|x| x.slot.clone()).zip(banks).collect::<Vec<_>>();
    let channels = if m.modules.iter().all(|x| matches!(x.form_factor, 0x09 | 0x0D)) { smbios_channels(&locators) } else { None };
    let names = slot_names(&locators);
    for (x, name) in m.modules.iter_mut().zip(names) {
        x.slot = name;
        if x.maker.is_empty() {
            x.maker = part_maker(&x.part);
        }
        if let (s, cl, true) = crate::tips::rated(x) {
            x.rated_speed = s;
            x.rated_cl = cl;
        }
    }
    m.channels = channel_text(m.modules.len(), channels);
    m.channel_count = channels;
    m
}

/// How many memory channels the sticks sit on, from the SMBIOS slot names (device locator, bank
/// locator) when every stick names its channel: Intel 12th gen and later "Controller0-ChannelA-DIMM0"
/// (DDR4: one channel per controller; the 13900KS's 4 × 8 GB are Controller0/1-ChannelA-DIMM0/1, two
/// channels, as its memory controller reports), older Intel "ChannelA-DIMM0", AMD "P0 CHANNEL A" in
/// the bank locator. None when a stick names none (the PawnIO live timings can still tell).
fn smbios_channels(raw: &[(String, String)]) -> Option<u32> {
    let mut seen: Vec<(u32, char)> = vec![];
    for (slot, bank) in raw {
        let up = format!("{slot} {bank}").to_uppercase();
        let controller = up.find("CONTROLLER").and_then(|i| up[i + 10..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok()).unwrap_or(0);
        let i = up.find("CHANNEL")?;
        let mut rest = up[i + 7..].chars().skip_while(|c| matches!(c, ' ' | '-' | '_'));
        let letter = rest.next().filter(|c| ('A'..='H').contains(c))?;
        if rest.next().is_some_and(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        if !seen.contains(&(controller, letter)) {
            seen.push((controller, letter));
        }
    }
    (!seen.is_empty()).then_some(seen.len() as u32)
}

/// SMBIOS slot names (device locator, bank locator), made unique: some boards call every slot
/// "DIMM 1" and keep the channel only in the bank locator (BIOSTAR X870E VALKYRIE: "P0 CHANNEL A" /
/// "P0 CHANNEL B"). Names that are already unique stay as the firmware wrote them.
fn slot_names(raw: &[(String, String)]) -> Vec<String> {
    raw.iter()
        .map(|(slot, bank)| {
            let bank = bank.trim();
            if bank.is_empty() || raw.iter().filter(|(s, _)| s == slot).count() < 2 {
                return slot.clone();
            }
            let up = bank.to_uppercase();
            let channel = up.rfind("CHANNEL").map(|i| up[i + 7..].trim().to_string()).filter(|c| !c.is_empty() && c.len() <= 2);
            match channel {
                Some(c) => tr!("通道 {c} · {slot}", c, slot),
                None => format!("{bank} · {slot}"),
            }
        })
        .collect()
}

/// "2 条（双通道）": the channel count comes from the memory controller (PawnIO live timings) or the
/// SMBIOS slot names (`smbios_channels`); without either only the stick count is known (two sticks
/// can sit on one channel).
fn channel_text(sticks: usize, channels: Option<u32>) -> String {
    match (sticks, channels) {
        (0, _) => String::new(),
        (1, _) => tr!("单条（单通道，带宽只有双通道的一半）"),
        (n, Some(1)) => tr!("{n} 条，但都在同一个通道上（单通道，带宽只有双通道的一半）", n),
        (n, Some(2)) => tr!("{n} 条（双通道）", n),
        (n, Some(c)) if c > 2 => tr!("{n} 条（{c} 通道）", n, c),
        (n, _) => tr!("{n} 条", n),
    }
}

// ------------------------------------------------------------------ graphics

#[derive(Serialize, Clone, Debug, Default)]
pub struct GpuInfo {
    pub name: String,
    /// "PCI\VEN_1002&DEV_744C&SUBSYS_0E3B1002&REV_C8" from DXGI's ids, for `known.rs`
    #[serde(skip)]
    pub pci: String,
    /// the driver version as Windows has it ("32.0.16.2147")
    #[serde(skip)]
    pub driver_raw: String,
    pub vendor: String,
    pub ids: String,
    pub vram: u64,
    pub shared: u64,
    pub driver: String,
    pub driver_date: String,
    /// chip code and architecture from the PCI ID ("GB206", "Blackwell"; empty when unknown)
    pub chip: String,
    pub arch: String,
    /// shader count and memory bus of AMD / Intel cards from `gpudb` (NVIDIA's come from NVML)
    pub spec: Option<crate::gpudb::Spec>,
    /// the CUDA cores NVIDIA sells this model with (`gpudb::cuda`), to compare with NVML's `nv.cores`
    pub cores_std: Option<u32>,
    /// memory bus width in bits (NVML for NVIDIA, else `spec`)
    pub mem_bus: Option<u32>,
    /// the memory chips as the card's driver gives them (`gddr::of`): kind ("GDDR7") and maker, translated;
    /// empty when the driver doesn't say, and for integrated graphics
    pub mem_kind: String,
    pub mem_maker: String,
    /// NVIDIA cards: the chip's factory value (ASIC quality, nvasic.rs); None when the driver gives none
    pub asic: Option<crate::nvasic::Asic>,
    pub nv: Option<nvml::NvGpu>,
    /// PCIe link as Windows recorded it at device start (pcie.rs); NVML's live link wins for NVIDIA
    pub link: Option<crate::pcie::Link>,
    /// devices on the rest of the processor's graphics lanes when the board split them
    /// (`pcie::lane_sharers`: M.2 drives, a second slot), for the narrow-link tip
    #[serde(skip)]
    pub lane_sharers: Vec<String>,
    /// PCI bus number (None when the adapter isn't on PCI)
    #[serde(skip)]
    pub bus: Option<u32>,
    /// hardware-accelerated GPU scheduling: Some(on) when the card and its driver support it
    /// (`accel::hw_scheduling`); the 13900KS's RTX 5070 on driver 621.47: on (Windows' default)
    pub hw_sched: Option<bool>,
    /// the largest memory window the CPU has into the card: NVML's BAR1 for NVIDIA, otherwise the
    /// biggest range Windows assigned (`pcie::largest_bar`); 0 = unknown or integrated graphics
    pub bar: u64,
    /// Resizable BAR (AMD: Smart Access Memory): `rebar_on` of `bar`; None when unknown
    pub rebar: Option<bool>,
    /// integrated graphics (`display::integrated`): its `vram` is what the BIOS takes from system
    /// memory (the 8700G's 780M: 2 GB of the 64 GB, so Windows gets 61.29 GB)
    pub integrated: bool,
    /// it has no driver of its own (`without_driver`): only its name, ids and chip are known
    pub no_driver: bool,
}

/// Resizable BAR is on when the window is larger than the classic 256 MB one (512 MB margin:
/// the window is a power of two, all of the video memory or more when it is on). Unknown without a
/// window size or for cards with up to 1 GB, where the classic window covers most of it anyway.
pub fn rebar_on(bar: u64, vram: u64) -> Option<bool> {
    (bar > 0 && vram > 1 << 30).then_some(bar > 512 << 20)
}

/// Names for a list of graphics adapters: identical cards get " #1", " #2" … numbered by PCI bus (slot
/// order on most boards; adapters without a bus last), other names stay as they are. The hardware page
/// (DXGI), NVML and the live monitor all number this way, so "#2" is the same card everywhere.
pub fn number_twins(cards: &[(String, Option<u32>)]) -> Vec<String> {
    cards
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            let twins: Vec<usize> = (0..cards.len()).filter(|j| cards[*j].0 == *name).collect();
            if twins.len() < 2 {
                return name.clone();
            }
            let key = |j: usize| (cards[j].1.is_none(), cards[j].1, j);
            let rank = twins.iter().filter(|j| key(**j) < key(i)).count();
            format!("{name} #{}", rank + 1)
        })
        .collect()
}

/// Which of these adapters are only another name for a card that is in the list itself: no place on the PCI
/// bus, but the name of one that has it. A program's virtual display looks like that (`accel::virtual_display`
/// tells most of them already).
pub fn mirrors(cards: &[(String, Option<u32>)]) -> Vec<bool> {
    cards.iter().map(|(name, bus)| bus.is_none() && cards.iter().any(|(n, b)| b.is_some() && n == name)).collect()
}

fn gpu_maker(vendor: u32) -> &'static str {
    match vendor {
        0x10DE => "NVIDIA",
        0x1002 | 0x1022 => "AMD",
        0x8086 => "Intel",
        0x5143 => "Qualcomm",
        _ => "",
    }
}

fn gpu_ids(vendor: u32, device: u32, subsys: u32, revision: u32) -> String {
    tr!("{id} · 子系统 {sub} · 版本 {rev}",
        id = format!("{vendor:04X}:{device:04X}"),
        sub = format!("{:04X}:{:04X}", subsys & 0xFFFF, subsys >> 16),
        rev = format!("{revision:02X}")
    )
}

/// The graphics cards in the PC that have no driver of their own, by PnP instance id: Windows runs them on
/// its basic display driver, or not at all (code 28: a notebook's second card, PCI class 03).
fn cards_without_driver(w: &wmi::WMIConnection, known: &[system::Gpu]) -> Vec<String> {
    let mut v: Vec<String> = known.iter().filter(|g| crate::intelcat::basic_display(&g.driver_version)).map(|g| g.pnp.clone()).collect();
    v.extend(
        system::wmi_rows(w, "SELECT DeviceID, CompatibleID FROM Win32_PnPEntity WHERE ConfigManagerErrorCode = 28")
            .iter()
            .filter(|r| system::var_list(r.get("CompatibleID")).iter().any(|c| c.to_ascii_uppercase().contains("CC_03")))
            .map(|r| system::var_str(r.get("DeviceID"))),
    );
    v.retain(|p| p.to_ascii_uppercase().starts_with(r"PCI\"));
    v
}

/// A card without a driver of its own. DXGI gives such a card Microsoft's ids (1414:008C, the numbers of its
/// software renderer, which every PC has), so it can't be told from there: the page left out an Arc B580
/// until its driver was in (COLORFUL X870E, 2026-12-25). Name and chip come from the PCI ids.
fn without_driver(pnp: &str, bus: Option<u32>) -> Option<GpuInfo> {
    let up = pnp.to_ascii_uppercase();
    let hex = |tag: &str| up.split_once(tag).and_then(|(_, r)| u32::from_str_radix(r.split(['&', '\\']).next()?, 16).ok());
    let (vendor, device) = (hex("VEN_")?, hex("DEV_")?);
    let (subsys, revision) = (hex("SUBSYS_").unwrap_or(0), hex("REV_").unwrap_or(0));
    let maker = gpu_maker(vendor);
    let chip = crate::gpudb::chip(vendor as u16, device as u16);
    let model = crate::gpudb::model(vendor as u16, device as u16);
    Some(GpuInfo {
        name: match model {
            Some(m) => format!("{maker} {m}"),
            None => tr!("{maker} 显卡 {id}", maker, id = format!("{vendor:04X}:{device:04X}")).trim().to_string(),
        },
        pci: format!("PCI\\VEN_{vendor:04X}&DEV_{device:04X}&SUBSYS_{subsys:08X}&REV_{revision:02X}"),
        vendor: maker.into(),
        ids: gpu_ids(vendor, device, subsys, revision),
        chip: chip.map(|c| c.code.to_string()).unwrap_or_default(),
        arch: chip.map(|c| c.arch.to_string()).unwrap_or_default(),
        bus,
        no_driver: true,
        ..Default::default()
    })
}

pub(crate) fn gpus() -> Vec<GpuInfo> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let w = system::wmi().ok();
    let wmi_gpus = w.as_ref().map(system::gpus).unwrap_or_default();
    let mut nv = nvml::gpus();
    let mut out = vec![];
    let (mut seen, mut found) = (vec![], vec![]);
    let Ok(f) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return out };
    let mut i = 0;
    while let Ok(a) = unsafe { f.EnumAdapters1(i) } {
        i += 1;
        let Ok(d) = (unsafe { a.GetDesc1() }) else { continue };
        if d.Flags & 2 != 0 || d.VendorId == 0x1414 {
            continue; // software / Microsoft Basic Render
        }
        let name = String::from_utf16_lossy(&d.Description).trim_matches(char::from(0)).trim().to_string();
        let luid = (d.AdapterLuid.HighPart, d.AdapterLuid.LowPart);
        if seen.contains(&luid) {
            continue; // the same adapter listed twice; two identical cards have different LUIDs
        }
        seen.push(luid);
        if !crate::accel::virtual_display(d.AdapterLuid) {
            found.push((d, name, crate::accel::pci_bus(d.AdapterLuid)));
        }
    }
    let mirror = mirrors(&found.iter().map(|x| (x.1.clone(), x.2)).collect::<Vec<_>>());
    for ((d, name, bus), _) in found.into_iter().zip(mirror).filter(|x| !x.1) {
        let vendor = gpu_maker(d.VendorId);
        // identical cards share a name: pair them with Windows' device list and NVML by PCI bus
        let w = bus
            .and_then(|b| wmi_gpus.iter().find(|g| g.name == name && crate::pcie::bus_number(&g.pnp) == Some(b)))
            .or_else(|| wmi_gpus.iter().find(|g| g.name == name));
        let chip = crate::gpudb::chip(d.VendorId as u16, d.DeviceId as u16);
        let spec = if d.VendorId == 0x10DE { None } else { crate::gpudb::spec(&name, chip.as_ref(), d.DedicatedVideoMemory as u64) };
        let lanes = crate::pcie::board_lanes(&name, chip.as_ref());
        let nvm = if d.VendorId == 0x10DE && !nv.is_empty() {
            // by bus, then by name; the only card left only when there is just one: never another
            // card's readings
            let k = bus
                .and_then(|b| nv.iter().position(|g| g.bus == Some(b)))
                .or_else(|| nv.iter().position(|g| g.name == name || g.name.starts_with(&format!("{name} #"))))
                .or_else(|| (nv.len() == 1).then_some(0));
            k.map(|k| {
                let mut g = nv.remove(k);
                g.pcie_max = crate::pcie::cap_text(&g.pcie_max, lanes);
                g
            })
        } else {
            None
        };
        let chips = if crate::display::integrated(&name, vendor) == Some(true) { None } else { crate::gddr::of(vendor, bus) }.unwrap_or_default();
        out.push(GpuInfo {
            mem_kind: chips.kind,
            mem_maker: if chips.maker.is_empty() { String::new() } else { crate::i18n::t(chips.maker) },
            pci: format!("PCI\\VEN_{:04X}&DEV_{:04X}&SUBSYS_{:08X}&REV_{:02X}", d.VendorId, d.DeviceId, d.SubSysId, d.Revision),
            driver_raw: w.map(|g| g.driver_version.clone()).unwrap_or_default(),
            ids: gpu_ids(d.VendorId, d.DeviceId, d.SubSysId, d.Revision),
            vendor: vendor.into(),
            // AMD: the driver's own total, as the live monitor shows it (NVIDIA: NVML's, in the UI)
            vram: w.filter(|_| vendor == "AMD").and_then(|g| crate::adlx::total_vram(&g.pnp)).unwrap_or(d.DedicatedVideoMemory as u64),
            shared: d.SharedSystemMemory as u64,
            driver: w.map(|g| if g.friendly_version.is_empty() { g.driver_version.clone() } else { tr!("{version}（{raw}）", version = g.friendly_version, raw = g.driver_version) }).unwrap_or_default(),
            driver_date: w.map(|g| g.driver_date.clone()).unwrap_or_default(),
            link: w.and_then(|g| gpu_link(&g.pnp, &name, vendor, lanes)),
            lane_sharers: w.filter(|_| crate::display::integrated(&name, vendor) != Some(true)).map(|g| crate::pcie::lane_sharers(&g.pnp)).unwrap_or_default(),
            chip: chip.map(|c| c.code.to_string()).unwrap_or_default(),
            arch: chip.map(|c| c.arch.to_string()).unwrap_or_default(),
            spec,
            cores_std: crate::gpudb::cuda(&name, d.VendorId as u16, d.DeviceId as u16),
            mem_bus: nvm.as_ref().and_then(|n| n.mem_bus).or(spec.and_then(|s| s.bus)),
            asic: None,
            bar: match &nvm {
                Some(n) if n.bar1_total > 0 => n.bar1_total,
                _ if crate::display::integrated(&name, vendor) == Some(true) => 0,
                _ => w.and_then(|g| crate::pcie::largest_bar(&g.pnp)).unwrap_or(0),
            },
            rebar: None,
            integrated: crate::display::integrated(&name, vendor) == Some(true),
            name,
            nv: nvm,
            bus,
            hw_sched: crate::accel::hw_scheduling(d.AdapterLuid),
            no_driver: false,
        });
    }
    for pnp in w.as_ref().map(|w| cards_without_driver(w, &wmi_gpus)).unwrap_or_default() {
        let bus = crate::pcie::bus_number(&pnp);
        if !out.iter().any(|g| g.bus.is_some() && g.bus == bus) {
            out.extend(without_driver(&pnp, bus));
        }
    }
    let names = number_twins(&out.iter().map(|g| (g.name.clone(), g.bus)).collect::<Vec<_>>());
    for (g, n) in out.iter_mut().zip(names) {
        g.name = n;
        g.rebar = rebar_on(g.bar, g.nv.as_ref().map(|n| n.mem_total).filter(|m| *m > 0).unwrap_or(g.vram));
    }
    if out.iter().any(|g| g.vendor == "NVIDIA") {
        let cards = crate::nvasic::read();
        for g in out.iter_mut().filter(|g| g.vendor == "NVIDIA") {
            g.asic = crate::nvasic::of(&cards, g.bus);
        }
    }
    // slot order (PCI bus), so "#1, #2, #3" read in order; adapters without a bus last
    out.sort_by_key(|g| (g.bus.is_none(), g.bus));
    out
}

/// PCIe link of a graphics adapter. None for integrated graphics (an internal connection, not a
/// slot). Behind a switch on the card Windows knows only the GPU-to-switch link (always full speed on
/// AMD's cards, Gen1 x1 on Intel's): AMD's driver gives the slot link, the card's capability stays
/// Windows'; Intel's gives both; other makers' cards get none.
fn gpu_link(pnp: &str, name: &str, vendor: &str, lanes: Option<u32>) -> Option<crate::pcie::Link> {
    if crate::display::integrated(name, vendor) == Some(true) {
        return None;
    }
    let l = crate::pcie::of_device(pnp)?;
    if !crate::pcie::behind_own_switch(pnp) {
        return Some(l.cap_width(lanes));
    }
    if vendor == "Intel" {
        let b = crate::igcl::bus(crate::pcie::bus_number(pnp)?)?;
        let ((generation, width), (max_generation, max_width)) = (b.now?, b.max?);
        return crate::pcie::Link::new(generation, width, max_generation, max_width);
    }
    let (generation, width) = if vendor == "AMD" { crate::adlx::bus_link(pnp)? } else { return None };
    crate::pcie::Link::new(generation, width, l.max_generation, l.max_width).map(|l| l.cap_width(lanes))
}

/// The ASIC quality row of the report; main.ts's hardware page shows the same. No value is said as
/// such: never 0, never a guess.
fn asic_text(a: Option<&crate::nvasic::Asic>) -> String {
    match a {
        Some(a) => format!("{:.1}%{}", a.quality, tr!("（Speedo {v}；NVIDIA 驱动给这个型号的范围是 {min}–{max}）", v = a.speedo, min = format!("{:.0}", a.min), max = format!("{:.0}", a.max))),
        None => format!("{}{}", tr!("读不到"), tr!("（NVIDIA 驱动没有给出这张显卡的数值）")),
    }
}

/// A graphics card's link for the report. One generation below the card's with every lane is what a
/// PCIe 4.0 slot, a slot set to Gen 4 in the BIOS or a PCIe 4.0 riser cable gives a PCIe 5.0 card; it
/// held at 4.0 under load too, so it is no power-saving state (9800X3D / X870E Taichi OCF, RX 9070 XT
/// on a Cooler Master PCIe 4.0 riser: ADLX 4.0 x16, HWiNFO 16 GT/s at idle and under load, 2026-12-21).
/// NVIDIA's own reading (`NvGpu.pcie_slot_gen`) says this for its cards; main.ts's `gpuLinkNote` is the
/// window's copy.
pub fn gpu_link_text(l: &crate::pcie::Link) -> String {
    if l.width == l.max_width && l.generation + 1 == l.max_generation {
        let note = if l.width >= 16 {
            tr!("（显卡支持 {max}；通道数没少、只低一档：主板插槽、BIOS 设置或竖装转接线只到 PCIe {g}.0 时就是这样，x16 下性能几乎不受影响）", max = l.max, g = l.generation)
        } else {
            tr!("（显卡支持 {max}；通道数没少、只低一档：主板插槽、BIOS 设置或竖装转接线只到 PCIe {g}.0 时就是这样）", max = l.max, g = l.generation)
        };
        format!("{}{}", l.now, note)
    } else {
        tr!("{now}（最高 {max}）", now = l.now, max = l.max)
    }
}

// ------------------------------------------------------------------ OS

#[derive(Serialize, Clone, Debug, Default)]
pub struct Os {
    pub name: String,
    pub version: String,
    pub build: String,
    pub installed: String,
    /// Date of the last feature update (empty when there was none): it resets InstallDate.
    pub upgraded: String,
    pub uptime: String,
    pub arch: String,
    pub computer: String,
    /// unclean restarts (Kernel-Power 41) in the last 30 days; how many of them followed a blue
    /// screen; local time of the latest
    pub unexpected: u32,
    pub unexpected_bsod: u32,
    pub unexpected_last: String,
    /// restarts after the power button was held down until the PC went off, not counted above, and
    /// the local time of the latest
    pub held_off: u32,
    pub held_off_last: String,
    /// the blue screens among them, newest first
    pub bsods: Vec<Bsod>,
    /// access violations inside Windows' .NET runtime (clr.dll / coreclr.dll) in the same 30 days:
    /// how many, the programs it ran in (newest first), local time of the newest
    pub runtime_crashes: u32,
    pub runtime_apps: Vec<String>,
    pub runtime_last: String,
    /// crashes of programs that drive graphics-card fans (`startup::gpu_fan_tool`) in the same 30
    /// days, newest first: each leaves the fans at the speed it last set (see `NvGpu::fan_manual`)
    pub fan_tool_crashes: Vec<ToolCrash>,
    /// hardware errors Windows recorded in the same 30 days (WHEA)
    pub hw_errors: crate::whea::HwErrors,
    /// which of these records Windows didn't give, by name (the hardware errors have their own
    /// `error`): a count of 0 then says nothing
    pub unread: Vec<String>,
    /// the active power plan as Windows names it (in the user's language) and its minimum processor
    /// state on mains power, %
    pub power_plan: String,
    pub cpu_min_state: Option<u32>,
    /// Riot Vanguard (VALORANT's anti-cheat) is installed: its kernel driver service `vgk` exists
    #[serde(skip)]
    pub vanguard: bool,
}

/// A blue screen as Windows wrote it into Kernel-Power 41 at the next start.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Bsod {
    /// local time
    pub time: String,
    pub code: u64,
    pub params: [u64; 4],
    /// "0x50 PAGE_FAULT_IN_NONPAGED_AREA"
    pub name: String,
    /// see `bit_flip`
    pub bit_flip: bool,
}

/// Stop codes by name (the ones blue screens on desktop PCs mostly show).
fn stop_name(code: u64) -> Option<&'static str> {
    Some(match code {
        0x0A => "IRQL_NOT_LESS_OR_EQUAL",
        0x18 => "REFERENCE_BY_POINTER",
        0x19 => "BAD_POOL_HEADER",
        0x1A => "MEMORY_MANAGEMENT",
        0x1E => "KMODE_EXCEPTION_NOT_HANDLED",
        0x24 => "NTFS_FILE_SYSTEM",
        0x3B => "SYSTEM_SERVICE_EXCEPTION",
        0x4E => "PFN_LIST_CORRUPT",
        0x50 => "PAGE_FAULT_IN_NONPAGED_AREA",
        0x51 => "REGISTRY_ERROR",
        0x74 => "BAD_SYSTEM_CONFIG_INFO",
        0x77 => "KERNEL_STACK_INPAGE_ERROR",
        0x7A => "KERNEL_DATA_INPAGE_ERROR",
        0x7B => "INACCESSIBLE_BOOT_DEVICE",
        0x7E => "SYSTEM_THREAD_EXCEPTION_NOT_HANDLED",
        0x7F => "UNEXPECTED_KERNEL_MODE_TRAP",
        0x8E => "KERNEL_MODE_EXCEPTION_NOT_HANDLED",
        0x9F => "DRIVER_POWER_STATE_FAILURE",
        0xC2 => "BAD_POOL_CALLER",
        0xD1 => "DRIVER_IRQL_NOT_LESS_OR_EQUAL",
        0xEA => "THREAD_STUCK_IN_DEVICE_DRIVER",
        0xED => "UNMOUNTABLE_BOOT_VOLUME",
        0xEF => "CRITICAL_PROCESS_DIED",
        0xFC => "ATTEMPTED_EXECUTE_OF_NOEXECUTE_MEMORY",
        0x101 => "CLOCK_WATCHDOG_TIMEOUT",
        0x109 => "CRITICAL_STRUCTURE_CORRUPTION",
        0x113 => "VIDEO_DXGKRNL_FATAL_ERROR",
        0x116 => "VIDEO_TDR_FAILURE",
        0x119 => "VIDEO_SCHEDULER_INTERNAL_ERROR",
        0x124 => "WHEA_UNCORRECTABLE_ERROR",
        0x133 => "DPC_WATCHDOG_VIOLATION",
        0x139 => "KERNEL_SECURITY_CHECK_FAILURE",
        0x13A => "KERNEL_MODE_HEAP_CORRUPTION",
        0x154 => "UNEXPECTED_STORE_EXCEPTION",
        0x1A1 => "WIN32K_CALLOUT_WATCHDOG_BUGCHECK",
        0xC000021A => "WINLOGON_FATAL_ERROR",
        _ => return None,
    })
}

/// The processor faulted fetching an instruction at an address one bit away from the instruction
/// it was running: something flipped a bit of the instruction pointer (unstable or damaged CPU or
/// memory), no driver jumps there. Only stop codes that give both addresses and the kind of access
/// (Microsoft's bug check reference): 0x50 (address, access with 0x10 = execute, instruction
/// address), 0x0A / 0xD1 (address, IRQL, access with bit 3 = execute, instruction address). A fetch
/// faults at the instruction itself, or a few bytes on when it crosses into the next page, so a
/// difference of 4 KB or more can't be a real fetch. The 13900KS test PC's one blue screen
/// (2026-12-15): 0x50, 0xfffff80761685a40 fetched by 0xfffff807e1685a40, which differ in bit 31.
pub(crate) fn bit_flip(code: u64, p: &[u64; 4]) -> bool {
    let (addr, ip) = match code {
        0x50 if p[1] & 0x10 != 0 => (p[0], p[2]),
        0x0A | 0xD1 if p[2] & 0x8 != 0 => (p[0], p[3]),
        _ => return false,
    };
    let d = addr ^ ip;
    ip != 0 && d.count_ones() == 1 && d >= 0x1000
}

/// A blue screen: time, stop code, parameters.
pub(crate) type Stop = (chrono::DateTime<chrono::Utc>, u64, [u64; 4]);

/// What the Kernel-Power 41 events say.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Restarts {
    pub n: u32,
    /// how many of `n` had a blue screen first
    pub bsod: u32,
    pub last: Option<chrono::DateTime<chrono::Utc>>,
    pub stops: Vec<Stop>,
    /// ended by holding the power button, not in `n`
    held: u32,
    held_last: Option<chrono::DateTime<chrono::Utc>>,
}

/// Kernel-Power 41 events as wevtutil prints them (/f:xml, newest first). Without a blue screen the
/// event tells two harmless kinds apart: power lost while asleep, in S3 (SleepInProgress) or Modern
/// Standby (ConnectedStandbyInProgress), and the power button held until the PC went off
/// (PowerButtonTimestamp, LongPowerButtonPressDetected; Microsoft's Event ID 41 article). A held
/// button may follow a freeze, so those are counted, but apart: nothing about them is "like a power cut".
/// `modern`: the PC has Modern Standby. Without it ConnectedStandbyInProgress says nothing about sleep:
/// a test bench that only knows S3 had it set after a freeze with the screen off and no sleep logged.
pub(crate) fn parse_kp41(xml: &str, modern: bool) -> Restarts {
    let mut out = Restarts::default();
    let field = |ev: &str, name: &str| ev.split(&format!("<Data Name='{name}'>")).nth(1).and_then(|r| r.split('<').next()).map(|v| v.trim().to_string());
    for ev in xml.split("<Event ").skip(1) {
        let on = |name: &str| field(ev, name).is_some_and(|v| !matches!(v.to_ascii_lowercase().as_str(), "" | "0" | "false" | "0x0"));
        let blue = field(ev, "BugcheckCode").is_some_and(|v| v != "0");
        // power lost while the PC slept (a laptop's battery ran flat, the plug pulled): not a crash.
        // SleepInProgress 6 isn't sleep but a fast startup or hibernation that couldn't be resumed
        // (Kernel-Boot 29 at the same start, 8700G, 2026-11): no crash either
        if !blue && (on("SleepInProgress") || modern && on("ConnectedStandbyInProgress")) {
            continue;
        }
        let time = ev
            .split("SystemTime='")
            .nth(1)
            .and_then(|r| r.get(..19))
            .and_then(|x| chrono::NaiveDateTime::parse_from_str(x, "%Y-%m-%dT%H:%M:%S").ok())
            .map(|t| t.and_utc());
        if !blue && (on("PowerButtonTimestamp") || on("LongPowerButtonPressDetected")) {
            out.held += 1;
            out.held_last = out.held_last.or(time);
            continue;
        }
        out.n += 1;
        let code = field(ev, "BugcheckCode").and_then(|v| v.parse::<u64>().ok()).map(plain_code);
        if let Some(c) = code.filter(|c| *c != 0) {
            out.bsod += 1;
            let hex = |k: usize| field(ev, &format!("BugcheckParameter{k}")).and_then(|v| u64::from_str_radix(v.trim_start_matches("0x").trim_start_matches("0X"), 16).ok()).unwrap_or(0);
            if let Some(t) = time {
                out.stops.push((t, c, [hex(1), hex(2), hex(3), hex(4)]));
            }
        }
        out.last = out.last.or(time);
    }
    out
}

/// The oldest of these events that wasn't a shutdown: when Windows recorded it (local time) and the
/// blue screen's stop code by name ("" = none, a freeze or a power cut). A PC that was turned off with
/// the power button held counts: that is how a freeze ends.
pub(crate) fn first_unclean(xml: &str) -> Option<(String, String)> {
    let modern = modern_standby().unwrap_or(true);
    let events: Vec<&str> = xml.split("<Event ").skip(1).collect();
    events.into_iter().rev().find_map(|ev| {
        let r = parse_kp41(&format!("<Event {ev}"), modern);
        let t = r.last.or(r.held_last).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
        (r.n + r.held > 0).then(|| (t, r.stops.first().map(|s| stop_text(s.1)).unwrap_or_default()))
    })
}

/// Small dumps and Kernel-Power 41 give some stop codes with 0x10000000 on top: 0x1000007E means the same as 0x7E
/// and has the same parameters (Microsoft's bug check reference: 0x1000007E, 0x1000007F, 0x1000008E, 0x100000EA).
/// The 7700X's dumps of 2026-12-23 and 12-26 say 0x1000007E, Windows Error Reporting says 0x0000007e.
pub(crate) fn plain_code(code: u64) -> u64 {
    if code >> 28 == 1 { code & 0x0FFF_FFFF } else { code }
}

/// "0x50 PAGE_FAULT_IN_NONPAGED_AREA"
pub(crate) fn stop_text(code: u64) -> String {
    stop_name(code).map(|n| format!("0x{code:X} {n}")).unwrap_or_else(|| format!("0x{code:X}"))
}

/// Unclean restarts in the last 30 days from the System log (readable without admin rights).
fn unexpected_restarts(o: &mut Os) {
    let q = "/q:*[System[Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41 and TimeCreated[timediff(@SystemTime) <= 2592000000]]]";
    let Ok(xml) = util::events("System", q, 200) else {
        o.unread.push(tr!("意外重启记录"));
        return;
    };
    let r = parse_kp41(&xml, modern_standby().unwrap_or(true));
    let local = |t: Option<chrono::DateTime<chrono::Utc>>| t.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
    o.unexpected = r.n;
    o.unexpected_bsod = r.bsod;
    o.unexpected_last = local(r.last);
    o.held_off = r.held;
    o.held_off_last = local(r.held_last);
    o.bsods = r
        .stops
        .into_iter()
        .map(|(t, code, params)| Bsod {
            time: t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string(),
            code,
            params,
            name: stop_text(code),
            bit_flip: bit_flip(code, &params),
        })
        .collect();
}

/// An access violation inside the .NET runtime itself (Application Error's ModuleName and ExceptionCode).
pub(crate) fn in_dotnet_runtime(module: &str, code: &str) -> bool {
    ["clr.dll", "coreclr.dll"].iter().any(|m| module.eq_ignore_ascii_case(m)) && code.eq_ignore_ascii_case("c0000005")
}

/// Application Error 1000 events as wevtutil prints them (/f:xml, newest first): access violations
/// (c0000005) inside the .NET runtime itself, as (count, programs, newest time). A program's own bug
/// crashes that program; the runtime crashing in several programs means broken system files or
/// hardware that corrupts data. The 13900KS test PC (2026-12-17): 25 in 30 days, nearly all at
/// clr.dll+0x12b60/0x12b63, in mscorsvw (the .NET compiler), PowerShell, an ASUS updater part and
/// a third-party host, while MSI Afterburner's and a game browser's own crashes don't count.
fn parse_runtime_crashes(xml: &str) -> (u32, Vec<String>, Option<chrono::DateTime<chrono::Utc>>) {
    let (mut n, mut apps, mut last) = (0, Vec::<String>::new(), None);
    let field = |ev: &str, name: &str| crash_field(ev, name).to_string();
    for ev in xml.split("<Event ").skip(1) {
        if !in_dotnet_runtime(&field(ev, "ModuleName"), &field(ev, "ExceptionCode")) {
            continue;
        }
        n += 1;
        let app = field(ev, "AppName");
        if !app.is_empty() && !apps.iter().any(|a| a.eq_ignore_ascii_case(&app)) {
            apps.push(app);
        }
        if last.is_none() {
            last = ev
                .split("SystemTime='")
                .nth(1)
                .and_then(|r| r.get(..19))
                .and_then(|x| chrono::NaiveDateTime::parse_from_str(x, "%Y-%m-%dT%H:%M:%S").ok())
                .map(|t| t.and_utc());
        }
    }
    (n, apps, last)
}

/// A field of an Application Error event (id 1000) as wevtutil prints it. Windows 11 names the fields,
/// Windows 10 writes them bare ("<Data>app.exe</Data>…"): there the position tells.
pub(crate) fn crash_field<'a>(ev: &'a str, name: &str) -> &'a str {
    let text = |r: &'a str| r.split('<').next().unwrap_or("").trim();
    if let Some(r) = ev.split(&format!("<Data Name='{name}'>")).nth(1) {
        return text(r);
    }
    let at = match name {
        "AppName" => 0,
        "ModuleName" => 3,
        "ExceptionCode" => 6,
        "AppPath" => 10,
        _ => return "",
    };
    // an empty one is printed "<Data/>" or "<Data></Data>"
    ev.split("<Data").skip(1).nth(at).and_then(|r| r.strip_prefix('>')).map(text).unwrap_or("")
}

/// A program's crashes in the Application log.
#[derive(Serialize, Clone, Debug, Default)]
pub struct ToolCrash {
    pub name: String,
    pub count: u32,
    /// local time of the newest
    pub last: String,
}

/// Crashes of programs that drive graphics-card fans, from the same Application Error events,
/// newest program first. 13900KS test PC (2026-12-17): MSI Afterburner 4.6.7 Beta 2, 6 in 30 days,
/// always mfc140.dll+0x2af5f3 (c0000005), the newest on 2026-12-16 00:03, after which its fan curve
/// left the RTX 5070's fans at 49 %.
fn parse_tool_crashes(xml: &str) -> Vec<ToolCrash> {
    let mut v: Vec<ToolCrash> = vec![];
    for ev in xml.split("<Event ").skip(1) {
        let app = crash_field(ev, "AppName").to_lowercase();
        let stem = app.strip_suffix(".exe").unwrap_or(&app);
        if !crate::startup::gpu_fan_tool(stem) {
            continue;
        }
        let name = crate::startup::fan_tool_name(stem);
        match v.iter_mut().find(|c| c.name == name) {
            Some(c) => c.count += 1,
            None => {
                let last = ev
                    .split("SystemTime='")
                    .nth(1)
                    .and_then(|r| r.get(..19))
                    .and_then(|x| chrono::NaiveDateTime::parse_from_str(x, "%Y-%m-%dT%H:%M:%S").ok())
                    .map(|t| t.and_utc().with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_default();
                v.push(ToolCrash { name, count: 1, last });
            }
        }
    }
    v
}

/// .NET runtime crashes in the last 30 days from the Application log (no admin rights needed).
fn runtime_crashes(o: &mut Os) {
    let q = "/q:*[System[Provider[@Name='Application Error'] and EventID=1000 and TimeCreated[timediff(@SystemTime) <= 2592000000]]]";
    let Ok(xml) = util::events("Application", q, 500) else {
        o.unread.push(tr!("程序崩溃记录"));
        return;
    };
    let (n, apps, last) = parse_runtime_crashes(&xml);
    o.fan_tool_crashes = parse_tool_crashes(&xml);
    o.runtime_crashes = n;
    o.runtime_apps = apps;
    o.runtime_last = last.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
}

/// The active power plan and its minimum processor state on mains power. "High performance" and
/// "Ultimate Performance" set it to 100 %: every busy core then runs at its top clock and voltage,
/// even under a light load. 13900KS test PC (2026-12-17, "High performance"): 6–12 % CPU load, the
/// cores at ~160 % of the 3.2 GHz base, package 62–68 W (cores 55–60 W) by the Energy Meter counters.
fn power_plan(o: &mut Os) {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::System::Power::{PowerGetActiveScheme, PowerReadACValueIndex, PowerReadFriendlyName};
    use windows::core::GUID;
    // GUID_PROCESSOR_SETTINGS_SUBGROUP / GUID_PROCESSOR_THROTTLE_MINIMUM (winnt.h)
    const PROCESSOR: GUID = GUID::from_u128(0x54533251_82be_4824_96c1_47b60b740d00);
    const MIN_STATE: GUID = GUID::from_u128(0x893dee8e_2bef_41e0_89c6_b55d0929964c);
    unsafe {
        let mut g: *mut GUID = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut g).is_err() || g.is_null() {
            return;
        }
        let mut v = 0u32;
        if PowerReadACValueIndex(None, Some(g), Some(&PROCESSOR), Some(&MIN_STATE), &mut v).is_ok() {
            o.cpu_min_state = Some(v);
        }
        let mut size = 0u32;
        let _ = PowerReadFriendlyName(None, Some(g), None, None, None, &mut size);
        if size >= 2 {
            let mut buf = vec![0u16; size as usize / 2];
            if PowerReadFriendlyName(None, Some(g), None, None, Some(buf.as_mut_ptr() as *mut u8), &mut size).is_ok() {
                o.power_plan = String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())]);
            }
        }
        let _ = LocalFree(Some(HLOCAL(g as _)));
    }
}

fn os() -> Os {
    let k = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let mut o = Os { arch: util::native_arch(), computer: util::env("COMPUTERNAME"), ..Default::default() };
    if let Ok(k) = k {
        let build: String = k.get_value("CurrentBuild").unwrap_or_default();
        let ubr: u32 = k.get_value("UBR").unwrap_or(0);
        let mut name: String = k.get_value("ProductName").unwrap_or_default();
        if build.parse::<u32>().unwrap_or(0) >= 22000 {
            name = name.replace("Windows 10", "Windows 11");
        }
        o.name = name;
        o.version = k.get_value("DisplayVersion").unwrap_or_default();
        o.build = format!("{build}.{ubr}");
        let t: u32 = k.get_value("InstallDate").unwrap_or(0);
        // Each feature update moves the previous install's values to SYSTEM\Setup\Source OS (…)
        let setup = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\Setup");
        let earlier: Vec<u32> = setup
            .map(|s| {
                util::sub_keys(&s)
                    .into_iter()
                    .filter(|n| n.starts_with("Source OS"))
                    .filter_map(|n| s.open_subkey(&n).ok()?.get_value::<u32, _>("InstallDate").ok())
                    .collect()
            })
            .unwrap_or_default();
        let day = |t: u32| {
            chrono::DateTime::from_timestamp(t as i64, 0)
                .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
                .unwrap_or_default()
        };
        let (first, upgraded) = install_dates(t, &earlier);
        if first > 0 {
            o.installed = day(first);
        }
        o.upgraded = upgraded.map(day).unwrap_or_default();
    }
    let secs = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() } / 1000;
    o.uptime = tr!("{d} 天 {h} 小时 {m} 分", d = secs / 86400, h = secs % 86400 / 3600, m = secs % 3600 / 60);
    unexpected_restarts(&mut o);
    runtime_crashes(&mut o);
    power_plan(&mut o);
    o.vanguard = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Services\vgk").is_ok();
    o.hw_errors = crate::whea::scan(30);
    o
}

/// (first install, last feature update) from the current InstallDate and the ones the feature
/// updates kept under Source OS. Unix seconds, 0 = unknown.
fn install_dates(current: u32, earlier: &[u32]) -> (u32, Option<u32>) {
    let first = earlier.iter().copied().filter(|&t| t > 0).chain((current > 0).then_some(current)).min().unwrap_or(0);
    // a day apart at least: the upgrade itself writes a Source OS key a few hours before InstallDate
    let upgraded = (current > 0 && first > 0 && current > first + 86400).then_some(current);
    (first, upgraded)
}

// ------------------------------------------------------------------ everything

#[derive(Serialize, Clone, Debug, Default)]
pub struct HwInfo {
    pub cpu: Cpu,
    pub board: Board,
    pub memory: Memory,
    pub gpus: Vec<GpuInfo>,
    /// NPUs (AI accelerators: AMD Ryzen AI, Intel AI Boost …)
    pub npus: Vec<system::Npu>,
    /// connected displays: connector, resolution, refresh rate and the adapter driving each
    pub displays: Vec<crate::display::Display>,
    /// laptop batteries: design vs full-charge capacity, state (empty on desktops)
    pub batteries: Vec<crate::battery::Battery>,
    pub os: Os,
    /// what only the PawnIO driver can read (empty parts carry the reason)
    pub ring0: Ring0Hw,
    /// graphics-card tuning programs that start with Windows (`startup::gpu_tuners`); looked up only
    /// when an NVIDIA card runs a power limit above its default or has a fan under manual control
    pub gpu_tuners: Vec<String>,
    /// the running program that can drive the graphics card's fans (`startup::gpu_fan_tool`, named by
    /// `startup::fan_tool_name`); only looked for when a fan is under manual control. With one running,
    /// manual mode is its fan curve at work and the speed follows the temperature: the hardware page
    /// said "fixed at 53 %" on the 13900KS (2026-12-18) while MSI Afterburner's curve ran (42 % at 35 °C)
    pub fan_tool: Option<String>,
    /// NVIDIA's global "Power management mode" (NVAPI driver settings, read-only); None without an
    /// NVIDIA card
    pub nv_power: Option<crate::nvapi::PowerMode>,
    /// the live monitor's last 10 minutes: (average load %, average CPU package power W, minutes),
    /// filled in just before the tips are made (`sensors::recent_cpu_power`), not part of the scan
    #[serde(skip)]
    pub cpu_recent: Option<(f64, f64, u64)>,
    /// the built-in list of maker-confirmed hardware and firmware defects, checked against this PC
    pub known: Vec<crate::known::Known>,
    /// BIOS age, the published security fixes it has or lacks, firmware update state (bios.rs)
    pub bios: crate::bios::Firmware,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Ring0Hw {
    /// ring0::Status.state ("ready", "not_installed", "need_admin" …)
    pub state: String,
    pub message: String,
    pub spd: Vec<crate::spd::Spd>,
    pub spd_err: String,
    pub timings: Option<crate::memtiming::Live>,
    pub timings_err: String,
    pub power: Option<crate::msr::PowerInfo>,
    pub power_err: String,
    /// AMD Ryzen: the SMU sensor table (PPT/TDC/EDC limits, fabric clocks, SVI3 rails)
    pub smu: Option<crate::smu::PmInfo>,
    pub smu_err: String,
    /// Intel 6th gen and later: the bus clock as it really runs (`msr::measure_bclk`)
    pub bclk: Option<crate::msr::Bclk>,
    pub bclk_err: String,
}

/// Give each SPD reading the SMBIOS slot name of the stick with the same serial number. The SMBus
/// address alone does not tell the slot: a laptop with one SO-DIMM per channel has them at 0x50
/// (channel A) and 0x51 (channel B), where the 2-per-channel guess says "A1" / "A2" (ASUS G513QY).
/// Sticks without a usable or unique serial keep the guess.
pub(crate) fn name_spd_slots(spd: &mut [crate::spd::Spd], modules: &[Module]) {
    for s in spd.iter_mut() {
        let serial = s.serial.trim();
        if serial.is_empty() || serial.chars().all(|c| c == '0' || c.eq_ignore_ascii_case(&'F')) {
            continue;
        }
        let hits: Vec<&Module> = modules.iter().filter(|m| m.serial.trim().eq_ignore_ascii_case(serial)).collect();
        if let [m] = hits.as_slice() {
            if !m.slot.trim().is_empty() {
                s.slot = m.slot.clone();
            }
        }
    }
}

/// The memory modules as SMBIOS lists them (slot names, serial numbers).
pub(crate) fn memory_modules() -> Vec<Module> {
    memory(&smbios()).modules
}

/// SPD, live memory timings and CPU power limits through PawnIO (read-only). Fast when the driver
/// isn't there; reading every SPD takes about a second the first time, then it is cached.
/// What a measured bus clock says: "spread" when it averages 0.15 % or more below 100 MHz (spread
/// spectrum swings it below; 0.5 % down-spread averages about 99.75 MHz, while a board without it runs
/// within a few hundredths of 100), "raised" above 100.5 MHz (overclocked), else "".
pub fn bclk_kind(mhz: f64) -> &'static str {
    if (90.0..99.85).contains(&mhz) {
        "spread"
    } else if mhz > 100.5 {
        "raised"
    } else {
        ""
    }
}

pub fn ring0_info() -> Ring0Hw {
    let st = crate::ring0::status();
    let mut r = Ring0Hw { state: st.state.clone(), message: st.message, ..Default::default() };
    if st.state != "ready" {
        return r;
    }
    match crate::spd::modules(false) {
        Ok(v) => {
            r.spd = v;
            name_spd_slots(&mut r.spd, &memory(&smbios()).modules);
        }
        Err(e) => r.spd_err = e,
    }
    match crate::memtiming::read() {
        Ok(v) => r.timings = Some(v),
        Err(e) => r.timings_err = e,
    }
    match crate::msr::power_info() {
        Ok(v) => r.power = Some(v),
        Err(e) => r.power_err = e,
    }
    if crate::msr::ident().0 == crate::msr::Vendor::Intel {
        // about one measurement in ten finds no three cores that held their multiplier (13900KS,
        // 2026-12-17): one more try, about 0.4 s
        match crate::msr::measure_bclk().or_else(|_| crate::msr::measure_bclk()) {
            Ok(v) => r.bclk = Some(v),
            Err(e) => r.bclk_err = e,
        }
    }
    if crate::msr::ident().0 == crate::msr::Vendor::Amd {
        match crate::smu::info() {
            Ok(v) => r.smu = Some(v),
            Err(e) => r.smu_err = e,
        }
    }
    crate::ring0::auto_diagnostics();
    r
}

pub fn info() -> HwInfo {
    // the event-log part (restarts, blue screens, WHEA, program crashes) runs several wevtutil
    // queries: ~0.5 s on the 13900KS, read while the CPU clock probe runs
    let os_job = std::thread::spawn(os);
    // network adapters, drive firmware and the Secure Boot servicing state for the known-defect list
    let dev_job = std::thread::spawn(crate::known::devices);
    let sm = smbios();
    let ver = {
        use windows::Win32::System::SystemInformation::{GetSystemFirmwareTable, RSMB};
        let mut b = [0u8; 8];
        let n = unsafe { GetSystemFirmwareTable(RSMB, 0, None) };
        if n >= 8 {
            let mut full = vec![0u8; n as usize];
            unsafe { GetSystemFirmwareTable(RSMB, 0, Some(&mut full)) };
            b.copy_from_slice(&full[..8]);
        }
        if b[1] > 0 { format!("{}.{}", b[1], b[2]) } else { String::new() }
    };
    let ring0 = ring0_info();
    let mut memory = memory(&sm);
    if let Some(c) = ring0.timings.as_ref().map(|t| t.controllers).filter(|c| *c > 0) {
        memory.channels = channel_text(memory.modules.len(), Some(c));
        memory.channel_count = Some(c);
    }
    let mut cpu = cpu(&sm);
    if cpu.vendor == "GenuineIntel" && intel_desktop_igpu(&cpu.name, cpu.model, cpu.mobile) {
        cpu.igpu_off = !system::intel_igpu_present();
    }
    let mut board = board(&sm, ver);
    if cpu.vendor == "GenuineIntel" {
        board.me_version = me_firmware();
    }
    let (battery, lid, pm_mobile) = power_hints();
    let hints = FormHints { chassis: chassis_type(&sm), battery, lid, pm_mobile, mobile_cpu: cpu.mobile, mobile_memory: mobile_memory(&memory.modules) };
    (board.laptop, board.laptop_why) = laptop_verdict(&hints);
    let npus = system::npus();
    let batteries = if battery { crate::battery::batteries() } else { vec![] };
    let gpus = gpus();
    let raised = gpus.iter().filter_map(|g| g.nv.as_ref()).any(|n| matches!((n.power_limit, n.power_default), (Some(l), Some(d)) if l > d + 5.0));
    let fan_manual = gpus.iter().filter_map(|g| g.nv.as_ref()).any(|n| n.fan_manual.is_some());
    let gpu_tuners = if raised || fan_manual { crate::startup::gpu_tuners() } else { vec![] };
    let fan_tool = if fan_manual { crate::procs::exe_names().iter().find(|e| crate::startup::gpu_fan_tool(e)).map(|e| crate::startup::fan_tool_name(e)) } else { None };
    let nv_power = if gpus.iter().any(|g| g.nv.is_some()) { nv_power_mode() } else { None };
    let displays = crate::display::displays();
    let os = os_job.join().unwrap_or_else(|_| Os { unread: vec![tr!("意外重启记录"), tr!("程序崩溃记录")], ..Default::default() });
    let bios = crate::bios::firmware(&cpu, &board, &sm);
    let known = crate::known::check(&known_facts(&cpu, &board, &gpus, dev_job.join().unwrap_or_else(|_| crate::known::Devices { disks_unread: true, ..Default::default() })));
    HwInfo { cpu, board, memory, gpus, npus, displays, os, batteries, ring0, gpu_tuners, fan_tool, nv_power, cpu_recent: None, known, bios }
}

fn known_facts(cpu: &Cpu, board: &Board, gpus: &[GpuInfo], d: crate::known::Devices) -> crate::known::Facts {
    // GPU-Z's ROP count for the card it shows, while it runs; not used when two cards share its ids
    let gz = crate::gpuz::card();
    let rops_of = |pci: &str| gz.as_ref().filter(|c| c.matches(pci) && gpus.iter().filter(|o| c.matches(&o.pci)).count() == 1).and_then(|c| c.rops);
    crate::known::Facts {
        intel: cpu.vendor == "GenuineIntel",
        amd: cpu.vendor == "AuthenticAMD",
        family: cpu.family,
        model: cpu.model,
        microcode: u32::from_str_radix(cpu.microcode.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).ok(),
        mobile: cpu.mobile,
        cpu_name: cpu.name.clone(),
        socket: cpu.socket.clone(),
        bios_date: crate::known::bios_date(&board.bios_date),
        bios: format!("{} {} ({})", board.bios_vendor, board.bios_version, board.bios_date).trim().to_string(),
        board: board.product.clone(),
        tpm: !board.tpm_missing,
        tpm_maker: d.tpm_maker,
        uefi: board.firmware == "UEFI",
        pk_test: d.pk_test,
        me: board.me_version.clone(),
        secure_boot_on: !board.secure_boot_off && board.firmware == "UEFI",
        sb_servicing: d.sb,
        nics: d.nics,
        disks: d.disks,
        disks_unread: d.disks_unread,
        gpus: gpus
            .iter()
            .map(|g| crate::known::Card {
                name: g.name.clone(),
                pci: g.pci.clone(),
                nv_driver: if g.vendor == "NVIDIA" { system::nvidia_friendly(&g.driver_raw) } else { None },
                rops: rops_of(&g.pci),
            })
            .collect(),
        build: crate::disk::windows_build(),
    }
}

/// Intel ME / CSME firmware version from Intel's ME WMI provider (namespace root\Intel_ME, class
/// ME_System, FWVersion; installed with Intel's ME driver package, readable without admin rights).
/// Board makers update the ME with their BIOS and name its version in the release notes (ASUS:
/// "update the corresponding Intel ME to version 16.1.40.2765"), so this row is what to compare.
/// The 13900KS's ROG STRIX Z690-A D4 with BIOS 4505: 16.1.38.2676 (2026-12-17). Windows' firmware
/// table (ESRT) has the same build in an unnamed entry, which isn't used.
fn me_firmware() -> String {
    let Ok(w) = wmi::WMIConnection::with_namespace_path("ROOT\\Intel_ME") else { return String::new() };
    let rows: Vec<std::collections::HashMap<String, wmi::Variant>> = w.raw_query("SELECT FWVersion FROM ME_System").unwrap_or_default();
    rows.iter()
        .find_map(|r| match r.get("FWVersion") {
            Some(wmi::Variant::String(s)) if s.split('.').count() == 4 => Some(s.trim().to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

/// The power management mode; with "prefer maximum performance" also what the cards were doing, because
/// the setting alone doesn't say whether they slow down with nothing to do.
fn nv_power_mode() -> Option<crate::nvapi::PowerMode> {
    let mut m = crate::nvapi::power_mode()?;
    if m.value == crate::nvapi::PREFER_MAX {
        (m.stays_fast, m.sample) = nvml::stays_fast(&nvml::at_rest());
    }
    if m.shader_cache_unlimited {
        (m.shader_cache_bytes, m.shader_cache_stale) = nv_shader_cache();
    }
    Some(m)
}

/// The NVIDIA shader caches' size and the part not written for 30 days (bytes): the files in
/// %LOCALAPPDATA%\NVIDIA\DXCache and GLCache (not sparse; checked on the 13900KS, on-disk size
/// equal to the length).
fn nv_shader_cache() -> (u64, u64) {
    let Some(local) = util::known_folder(&windows::Win32::UI::Shell::FOLDERID_LocalAppData) else { return (0, 0) };
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 86400);
    let (mut all, mut stale) = (0, 0);
    for dir in ["DXCache", "GLCache"] {
        let Ok(rd) = std::fs::read_dir(local.join("NVIDIA").join(dir)) else { continue };
        for md in rd.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()) {
            all += md.len();
            if md.modified().is_ok_and(|t| t < old) {
                stale += md.len();
            }
        }
    }
    (all, stale)
}

impl Module {
    /// soldered to the board: SMBIOS "row of chips", or LPDDR (which is always soldered)
    pub fn soldered(&self) -> bool {
        self.form_factor == 0x0B || self.kind.starts_with("LPDDR")
    }
}

/// Every module is a SO-DIMM, soldered, or LPDDR.
fn mobile_memory(mods: &[Module]) -> bool {
    !mods.is_empty() && mods.iter().all(|m| m.form_factor == 0x0D || m.soldered())
}

// ------------------------------------------------------------------ text report

fn gb(b: u64) -> String {
    util::fmt_size(b)
}

/// A memory capacity: whole gigabytes as such ("32 GB", as the sticks' labels and Task Manager say).
fn cap_size(b: u64) -> String {
    let g = b as f64 / 1073741824.0;
    if g >= 1.0 && (g - g.round()).abs() < 0.005 { format!("{} GB", g.round()) } else { gb(b) }
}

/// A graphics card's memory as sold: Windows (11.66 GB) and the driver (11.94 GB) report less than
/// the 12 GB of an RTX 5070 because the driver reserves some, so sizes from 1.5 GB up are rounded
/// to whole GB, as the live monitor does. Smaller ones (integrated graphics) stay exact.
pub fn vram_text(b: u64) -> String {
    let g = b as f64 / 1073741824.0;
    if g >= 1.5 { format!("{:.0} GB", g) } else { util::fmt_size(b) }
}

/// Bring the highest clocks to what the live monitor has measured since this read: the read at start
/// shares the CPU with the start-up scans (13900KS: P-cores 5390 MHz then, 5791 MHz in the monitor
/// minutes later), and the tips and the report name these peaks. True when one went up.
/// Memory in use now, as Task Manager counts it (`sensors::memory_now`): the hardware read is
/// cached from the start, and the report names the figure.
pub fn refresh_memory(m: &mut Memory) {
    if let Some((in_use, total)) = crate::sensors::memory_now() {
        m.used = in_use;
        m.load = ((in_use as f64 / total as f64) * 100.0).round() as u32;
    }
}

/// What the fan row and the fan tip depend on, for the window to update them (`refresh_fans`).
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct FanState {
    /// (NVML index, `NvGpu::fan_manual`) per NVIDIA card
    pub manual: Vec<(usize, Option<u32>)>,
    pub fan_tool: Option<String>,
    pub gpu_tuners: Vec<String>,
}

impl FanState {
    pub fn of(h: &HwInfo) -> FanState {
        let manual = h.gpus.iter().filter_map(|g| g.nv.as_ref()).map(|n| (n.index, n.fan_manual)).collect();
        FanState { manual, fan_tool: h.fan_tool.clone(), gpu_tuners: h.gpu_tuners.clone() }
    }
}

/// Reads the graphics fans' control mode and the running fan programs again: a fan program opened
/// or closed after the hardware read at start changes both (13900KS, 2026-12-19: MSI Afterburner
/// was opened a minute after the read, its curve ran the fans at 55 % at 60 °C, and the tip still
/// said "fixed at 55 %" because no fan program had been running at the read). True when anything
/// changed. A few NVML calls and one process snapshot; the startup entries only when they are
/// needed and weren't read.
pub fn refresh_fans(h: &mut HwInfo) -> bool {
    let before = FanState::of(h);
    if before.manual.is_empty() {
        return false;
    }
    for (i, m) in crate::nvml::fans_now() {
        if let Some(n) = h.gpus.iter_mut().filter_map(|g| g.nv.as_mut()).find(|n| n.index == i) {
            n.fan_manual = m;
        }
    }
    let manual = h.gpus.iter().filter_map(|g| g.nv.as_ref()).any(|n| n.fan_manual.is_some());
    h.fan_tool = if manual { crate::procs::exe_names().iter().find(|e| crate::startup::gpu_fan_tool(e)).map(|e| crate::startup::fan_tool_name(e)) } else { None };
    if manual && h.gpu_tuners.is_empty() {
        h.gpu_tuners = crate::startup::gpu_tuners();
    }
    FanState::of(h) != before
}

pub fn refresh_peaks(h: &mut HwInfo) -> bool {
    let (p, e) = (clock::peak("P").max(h.cpu.p_peak_mhz), clock::peak("E").max(h.cpu.e_peak_mhz));
    let up = p > h.cpu.p_peak_mhz || e > h.cpu.e_peak_mhz;
    (h.cpu.p_peak_mhz, h.cpu.e_peak_mhz) = (p, e);
    up
}

/// What went wrong in the last 30 days, for both text reports: (name, text) per line. Empty means that
/// everything was read and nothing was found; a log Windows didn't give has a line of its own.
pub fn event_lines(o: &Os) -> Vec<(String, String)> {
    let mut v = Vec::new();
    if o.unexpected > 0 {
        v.push((tr!("意外重启"), tr!("最近 30 天 {n} 次（其中蓝屏 {bsod} 次），最近一次 {last}", n = o.unexpected, bsod = o.unexpected_bsod, last = o.unexpected_last)));
        for b in &o.bsods {
            let params = b.params.iter().map(|p| format!("0x{p:x}")).collect::<Vec<_>>().join(", ");
            let flip = if b.bit_flip { tr!("；出错地址和正在执行的指令地址只差一个二进制位，像是硬件让数据翻转了一位") } else { String::new() };
            v.push((tr!("蓝屏"), format!("{} {} ({params}){flip}", b.time, b.name)));
        }
    }
    // someone whose PC freezes holds the button down: without this line the report said nothing of it
    if o.held_off > 0 {
        v.push((tr!("长按电源键关机"), tr!("最近 30 天 {n} 次，最近一次 {last}", n = o.held_off, last = o.held_off_last)));
    }
    if !o.unread.is_empty() {
        v.push((tr!("没读到"), o.unread.join(&tr!("、"))));
    }
    let he = &o.hw_errors;
    let mut hw = |s: String| v.push((tr!("硬件错误"), s));
    if !he.error.is_empty() {
        hw(tr!("这次没读到：{e}", e = he.error));
    }
    if he.truncated {
        hw(tr!("Windows 记下的硬件错误太多，只读了最近的 3000 条，下面的次数是至少这么多，更早的没算进去。"));
    }
    if he.boot > 0 {
        hw(tr!("最近 30 天开机时 BIOS 报告了 {n} 次致命错误（上次死机留下的），最近一次 {last}", n = he.boot, last = he.boot_last));
    }
    for g in &he.groups {
        let what = if g.place.is_empty() { g.what.clone() } else { tr!("{place}：{what}", place = g.place, what = g.what) };
        let n = if g.fatal { tr!("致命 {n} 次", n = g.count) } else { tr!("已纠正 {n} 次", n = g.count) };
        hw(tr!("{what}（{n}，最近一次 {last}）", what, n, last = g.last));
    }
    v
}

/// "24 核 32 线程（8 性能核 + 16 能效核）"
pub fn cores_text(c: &Cpu) -> String {
    if c.p_cores > 0 {
        tr!("{cores} 核 {threads} 线程（{p} 性能核 + {e} 能效核）", cores = c.cores, threads = c.threads, p = c.p_cores, e = c.e_cores)
    } else {
        tr!("{cores} 核 {threads} 线程", cores = c.cores, threads = c.threads)
    }
}

/// The processor's power limits as the chip has them now ("" when nothing reads them): Intel's PL1 / PL2,
/// AMD's PPT / TDC / EDC.
pub fn power_limits(r: &Ring0Hw) -> String {
    if let Some(p) = &r.power {
        let w = |x: Option<f64>| x.map(|v| if v >= 4000.0 { tr!("不限") } else { format!("{v:.0} W") }).unwrap_or("?".into());
        let (pl1, pl2) = (w(p.pl1), w(p.pl2));
        let v = match p.tau {
            Some(tau) => tr!("PL1 {pl1} / PL2 {pl2}（PL2 持续 {tau:.0} 秒）", pl1, pl2, tau),
            None => format!("PL1 {pl1} / PL2 {pl2}"),
        };
        return if p.locked { tr!("{limits}，BIOS 已锁定", limits = v) } else { v };
    }
    let Some(p) = &r.smu else { return String::new() };
    let n = &p.now;
    let f = |x: Option<f64>, unit: &str| x.map(|v| format!("{v:.0} {unit}")).unwrap_or("?".into());
    // a mobile chip's table (Dragon Range) has STAPM / fast / slow PPT instead of one PPT
    let ppt = if n.ppt_limit.is_some() || n.stapm_limit.is_none() { format!("PPT {} · ", f(n.ppt_limit, "W")) } else { String::new() };
    format!("{ppt}TDC {} · EDC {}", f(n.tdc_limit, "A"), f(n.edc_limit, "A"))
}

/// The memory's size: the sticks' capacity, and what Windows gets of it when the hardware keeps some back.
pub fn memory_total(m: &Memory) -> String {
    let installed: u64 = m.modules.iter().map(|x| x.size).sum();
    if installed > m.total + 1048576 {
        tr!("{installed}（Windows 可用 {usable}）", installed = cap_size(installed), usable = gb(m.total))
    } else if installed > 0 {
        cap_size(installed)
    } else {
        gb(m.total)
    }
}

/// One stick: size, kind, rated and running speed, maker, part number.
pub fn module_text(x: &Module) -> String {
    let cl = x.rated_cl.map(|c| format!(" CL{c}")).unwrap_or_default();
    tr!("{size} {kind} 标称 {speed} MT/s{cl}（运行在 {configured} MT/s）{maker} {part}",
        size = cap_size(x.size),
        kind = x.kind,
        speed = if x.rated_speed > 0 { x.rated_speed } else { x.speed },
        cl,
        configured = x.configured,
        maker = x.maker,
        part = x.part
    )
}

/// "Samsung SSD 980 PRO 2TB（NVMe，SSD，1.82 TB）"; Windows doesn't say SSD or HDD for most USB devices.
pub fn drive_text(d: &crate::disk::Disk) -> String {
    let media = if d.removable { tr!("U 盘 / 存储卡") } else { d.media.clone() };
    if media.is_empty() {
        tr!("{model}（{bus}，{size}）", model = d.model, bus = d.bus, size = d.size_text)
    } else {
        tr!("{model}（{bus}，{media}，{size}）", model = d.model, bus = d.bus, media, size = d.size_text)
    }
}

pub fn report(h: &HwInfo, disks: &[crate::disk::Disk]) -> String {
    let mut r = String::new();
    let mut line = |k: &str, v: &str| {
        if !v.is_empty() {
            let gap = if k.chars().count() >= 12 { " " } else { "" };
            r.push_str(&format!("  {k:<12}{gap}{v}\n"));
        }
    };
    let c = &h.cpu;
    line(&tr!("报告时间"), &chrono::Local::now().format("%Y-%m-%d %H:%M").to_string());
    line(
        &tr!("生成工具"),
        &tr!("机灵 RigWise {version}（作者 {author}，免费开源：{url}）", version = env!("CARGO_PKG_VERSION"), author = crate::util::AUTHOR, url = crate::util::HOME),
    );
    line(&tr!("电脑名"), &h.os.computer);
    line(&tr!("系统"), &tr!("{name} {version}（Build {build}，{arch}）", name = h.os.name, version = h.os.version, build = h.os.build, arch = h.os.arch));
    line(&tr!("安装日期"), &h.os.installed);
    if !h.os.upgraded.is_empty() {
        line(&tr!("最近一次大版本升级"), &h.os.upgraded);
    }
    line(&tr!("已运行"), &h.os.uptime);
    if !h.os.power_plan.is_empty() {
        let min = h.os.cpu_min_state.map(|n| tr!("（最小处理器状态 {n}%）", n)).unwrap_or_default();
        line(&tr!("电源计划"), &format!("{}{min}", h.os.power_plan));
    }
    for (k, v) in event_lines(&h.os) {
        line(&k, &v);
    }
    line("", "");
    line(&tr!("处理器"), &c.name);
    line(&tr!("代号"), &c.codename);
    line(&tr!("插槽"), &c.socket);
    line(&tr!("核心/线程"), &cores_text(c));
    let freq = if c.e_max_mhz > 0 {
        tr!("基础 {base} MHz；读取时实测 {max} MHz（性能核 {p} MHz，能效核 {e} MHz）", base = c.base_mhz, max = c.max_mhz, p = c.p_max_mhz, e = c.e_max_mhz)
    } else {
        tr!("基础 {base} MHz；读取时实测 {max} MHz", base = c.base_mhz, max = c.max_mhz)
    };
    line(&tr!("频率"), &freq);
    // hybrid CPUs: the live monitor's probe may have seen higher clocks than the read at start (fewer busy cores)
    let (pp, ep) = (c.p_peak_mhz > c.p_max_mhz + 50, c.e_peak_mhz > c.e_max_mhz + 50);
    if c.e_max_mhz > 0 && (pp || ep) {
        line(&tr!("运行中最高"), &tr!("性能核 {p} MHz，能效核 {e} MHz（机灵这次运行中实测到的最高频率）", p = c.p_peak_mhz.max(c.p_max_mhz), e = c.e_peak_mhz.max(c.e_max_mhz)));
    }
    if let Some(b) = &h.ring0.bclk {
        let what = match bclk_kind(b.mhz) {
            "spread" => tr!("{mhz:.2} MHz（实测，低于 100 MHz：开了展频）", mhz = b.mhz),
            "raised" => tr!("{mhz:.2} MHz（实测，调高了：外频超频）", mhz = b.mhz),
            _ => tr!("{mhz:.2} MHz（实测）", mhz = b.mhz),
        };
        line(&tr!("外频"), &what);
    } else if c.vendor == "AuthenticAMD" && c.bus_mhz > 100 {
        // AMD without PawnIO: TSC / base clock (`cpu`), as the hardware page shows it; the 9800X3D on
        // the X670E Taichi Carrara runs 104 MHz (TSC 4888 MHz, base 4700, 2026-12-20)
        line(&tr!("外频"), &format!("{} MHz{}", c.bus_mhz, tr!("（实测。高于 100 MHz：外频被调高了，属于超频）")));
    }
    line(&tr!("家族/型号"), &format!("Family {:X}h · Model {:X}h · Stepping {}", c.family, c.model, c.stepping));
    line(&tr!("微码"), &c.microcode);
    line(&tr!("虚拟化"), &c.virtualization);
    if c.igpu_off {
        line(&tr!("核显"), &tr!("已在 BIOS 里关闭"));
    }
    line(&tr!("指令集"), &c.features.join(" "));
    for k in &c.caches {
        let name = match k.core.as_str() {
            "P" => tr!("L{level} {kind}缓存（性能核）", level = k.level, kind = k.kind),
            "E" => tr!("L{level} {kind}缓存（能效核）", level = k.level, kind = k.kind),
            _ => tr!("L{level} {kind}缓存", level = k.level, kind = k.kind),
        };
        let size = if k.shared_by > 1 && k.level < 3 {
            tr!("{size} KB × {count}（{ways} 路，{bytes} 字节行，每 {n} 个核心共用一份）", size = k.size_kb, count = k.count, ways = k.ways, bytes = k.line, n = k.shared_by)
        } else {
            tr!("{size} KB × {count}（{ways} 路，{bytes} 字节行）", size = k.size_kb, count = k.count, ways = k.ways, bytes = k.line)
        };
        line(&name, &size);
    }
    if c.l3.len() > 1 {
        for (i, d) in c.l3.iter().enumerate() {
            line(&if d.ccx { tr!("CCX {n}", n = i + 1) } else { tr!("CCD {n}", n = i + 1) }, &l3_text(d));
        }
    }
    if let Some(x) = &c.x3d {
        line(&tr!("3D V-Cache 调度"), &x3d_text(x));
    }
    line(&tr!("功耗墙"), &power_limits(&h.ring0));
    if let Some(p) = &h.ring0.power {
        if let Some(t) = p.tjmax {
            let v = match p.tcc_offset.filter(|o| *o > 0) {
                Some(o) => tr!("{t:.0} °C（提前 {o} °C 降频）", t, o),
                None => format!("{t:.0} °C"),
            };
            line(&tr!("温度墙"), &v);
        }
    }
    if let Some(p) = &h.ring0.smu {
        let n = &p.now;
        let f = |x: Option<f64>, unit: &str| x.map(|v| format!("{v:.0} {unit}")).unwrap_or("?".into());
        if n.stapm_limit.is_some() {
            line(&tr!("持续 / 短时 / 长时功耗墙"), &format!("STAPM {} · PPT FAST {} · PPT SLOW {}", f(n.stapm_limit, "W"), f(n.ppt_fast_limit, "W"), f(n.ppt_slow_limit, "W")));
        }
        if n.thm_limit.is_some() {
            line(&tr!("温度墙"), &f(n.thm_limit, "°C"));
        }
        if n.skin_limit.is_some() {
            line(&tr!("机身表面温度上限"), &f(n.skin_limit, "°C"));
        }
        line(&tr!("总线频率"), &format!("FCLK {} · UCLK {} · MCLK {}", f(n.fclk, "MHz"), f(n.uclk, "MHz"), f(n.mclk, "MHz")));
        line(&tr!("SMU 固件"), &tr!("{fw}（传感器表 {table}）", fw = p.smu_fw, table = p.table_version));
    }
    let b = &h.board;
    line("", "");
    line(&tr!("主板"), &format!("{} {} {}", b.maker, b.product, b.version).trim().to_string());
    line(&tr!("整机型号"), &b.system);
    let kind = if b.laptop { tr!("笔记本") } else { tr!("台式机 / 其他") };
    let why = if b.laptop_why.is_empty() { tr!("固件没有说明") } else { b.laptop_why.clone() };
    line(&tr!("机器类型"), &tr!("{a}（{b}）", a = kind, b = why));
    line("BIOS", &tr!("{vendor} {version}（{date}）", vendor = b.bios_vendor, version = b.bios_version, date = b.bios_date));
    if !b.me_version.is_empty() {
        line(&tr!("Intel ME 固件"), &b.me_version);
    }
    if !b.agesa.is_empty() {
        line("AGESA", &b.agesa);
    } else if !h.bios.agesa_noted.is_empty() {
        line("AGESA", &tr!("{v}（按 BIOS 更新说明）", v = h.bios.agesa_noted));
    }
    for f in h.bios.fixes.iter().filter(|f| f.state != "fixed") {
        let state = if f.state == "missing" { tr!("没有修复") } else { tr!("无法确认") };
        let what = if f.cve.is_empty() { format!("{} {}", f.id, f.name) } else { tr!("{id} {name}（{cve}）", id = f.id, name = f.name, cve = f.cve) };
        let text = if f.why.is_empty() { tr!("{what}：{state}", what, state) } else { tr!("{what}：{state}。{why}", what, state, why = f.why) };
        line(&tr!("BIOS 安全修复"), &text);
    }
    line(&tr!("启动方式"), &b.firmware);
    line(&tr!("安全启动"), &b.secure_boot);
    line("TPM", &b.tpm);
    if !b.memory_integrity.is_empty() {
        line(&tr!("内存完整性（内核隔离）"), &b.memory_integrity);
    }
    let m = &h.memory;
    line("", "");
    line(&tr!("内存"), &tr!("{total}，已用 {load}%，{channels}", total = memory_total(m), load = m.load, channels = m.channels));
    for x in &m.modules {
        line(&x.slot, &module_text(x));
    }
    for x in &h.ring0.spd {
        let prof = |p: &crate::spd::Profile| format!("{} {} MT/s {}{}", p.name, p.speed, p.short(), p.voltage.map(|v| format!(" {v:.2} V")).unwrap_or_default());
        let mut v = vec![format!("{} {}", x.kind, x.part)];
        if !x.dram_maker.is_empty() {
            v.push(if x.die.is_empty() { tr!("颗粒 {maker}", maker = x.dram_maker) } else { tr!("颗粒 {maker} {die}", maker = x.dram_maker, die = x.die) });
            if !x.die_rev.is_empty() {
                v.push(tr!("SPD 写的颗粒版本 {rev}-die（0x{hex}）", rev = x.die_rev, hex = x.dram_stepping));
            }
        }
        v.extend(x.jedec.iter().map(prof));
        v.extend(x.profiles.iter().map(prof));
        if let Some(p) = &x.pmic {
            let rails: Vec<String> = [("VDD", p.vdd), ("VDDQ", p.vddq), ("VPP", p.vpp)].iter().filter_map(|(n, v)| v.map(|v| format!("{n} {v:.3} V"))).collect();
            if !rails.is_empty() {
                v.push(tr!("PMIC（{maker}）实测 {rails}", maker = p.maker, rails = rails.join(" · ")));
            }
        }
        line(&format!("SPD {}", x.slot), &v.join(&tr!("；")));
    }
    if let Some(t) = &h.ring0.timings {
        // "6000 MT/s Gear 2 " (AMD: "GDM 开" in its place)
        let cr = (!t.cmd_rate.is_empty()).then(|| tr!("指令速率 {cr}", cr = t.cmd_rate));
        let head: String = [t.speed.map(|s| format!("{s:.0} MT/s")), Some(t.gear.clone()), cr].into_iter().flatten().filter(|s| !s.is_empty()).map(|s| s + " ").collect();
        for c in t.channels.iter().take(if t.uniform { 1 } else { usize::MAX }) {
            let x = &c.t;
            let mut parts = vec![x.short(), format!("tRC {}", x.rc)];
            if let Some(v) = x.rfc {
                parts.push(match x.rfc_ns {
                    Some(ns) => tr!("tRFC {v}（{ns:.0} ns）", v, ns),
                    None => format!("tRFC {v}"),
                });
            }
            if let Some(v) = x.refi {
                parts.push(format!("tREFI {v}"));
            }
            let label = if t.uniform { tr!("实时时序") } else { c.label.clone() };
            line(&label, &format!("{head}{}", parts.join(&tr!("，"))));
        }
    }
    for g in &h.gpus {
        line("", "");
        line(&tr!("显卡"), &g.name);
        if g.no_driver {
            line(&tr!("驱动"), &tr!("还没装（现在用的是 Windows 自带的基本显示驱动）"));
            line(&tr!("硬件 ID"), &g.ids);
            if !g.chip.is_empty() {
                line(&tr!("图形芯片"), &format!("{} · {}", g.chip, g.arch));
            }
            continue;
        }
        line(&tr!("显存"), &vram_text(g.nv.as_ref().map(|n| n.mem_total).filter(|m| *m > 0).unwrap_or(g.vram)));
        line(&tr!("驱动"), &format!("{} {}", g.driver, g.driver_date));
        line(&tr!("硬件 ID"), &g.ids);
        if !g.chip.is_empty() {
            line(&tr!("图形芯片"), &format!("{} · {}", g.chip, g.arch));
        }
        if let Some(s) = g.spec {
            if g.vendor == "Intel" {
                line(&tr!("着色单元"), &tr!("{n}（{u} 个 Xe 核心）", n = s.shaders, u = s.units));
            } else {
                line(&tr!("流处理器"), &tr!("{n}（{u} 个计算单元）", n = s.shaders, u = s.units));
            }
        }
        if !g.mem_kind.is_empty() || !g.mem_maker.is_empty() {
            line(&tr!("显存颗粒"), &[&g.mem_kind, &g.mem_maker].into_iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · "));
        }
        if let Some(b) = g.mem_bus {
            line(&tr!("显存位宽"), &tr!("{n} 位", n = b));
        }
        if g.vendor == "NVIDIA" {
            line(&tr!("体质分（ASIC Quality）"), &asic_text(g.asic.as_ref()));
        }
        if let Some(n) = &g.nv {
            line("VBIOS", &n.vbios);
            line(
                &tr!("总线"),
                &match n.pcie_slot_gen {
                    Some(slot) => tr!("{now}（显卡支持 {max}，插槽限制在 PCIe {slot}.0）", now = n.pcie_now, max = n.pcie_max, slot),
                    None => tr!("{now}（最高 {max}）", now = n.pcie_now, max = n.pcie_max),
                },
            );
            if let Some(r) = n.pcie_replays {
                line(&tr!("PCIe 数据重传"), &tr!("这次开机以来 {n} 次", n = r));
            }
            if let Some(cores) = n.cores {
                let note = match g.cores_std {
                    Some(std) if cores > std => tr!("（标准是 {std}，多 {n}，可能用工具解锁过）", std, n = cores - std),
                    Some(std) if cores < std => tr!("（标准是 {std}，少 {n}）", std, n = std - cores),
                    _ => String::new(),
                };
                line(&tr!("CUDA 核心"), &format!("{cores}{note}"));
            }
            if let Some(p) = n.power_limit {
                line(&tr!("功耗墙"), &tr!("{p:.0} W（默认 {def:.0} W，可调 {min:.0}–{max:.0} W）", p, def = n.power_default.unwrap_or(0.0), min = n.power_min.unwrap_or(0.0), max = n.power_max.unwrap_or(0.0)));
            }
            if let Some(s) = n.fan_manual {
                let text = match &h.fan_tool {
                    Some(tool) => tr!("由 {tool} 按它的风扇曲线控制（读取时 {s}%）", tool, s),
                    None => tr!("手动，固定在 {s}%", s),
                };
                line(&tr!("风扇控制"), &text);
            }
            if let (Some(o), Some(m)) = (n.mem_oc, n.clock_mem_max) {
                line(&tr!("显存超频"), &tr!("+{o} MHz（现在 {now} MHz，出厂最高 {m} MHz）", o, now = m + o, m));
            }
            if let Some(m) = &h.nv_power {
                let mode = match m.value {
                    crate::nvapi::PREFER_MAX => {
                        let note = match m.stays_fast {
                            Some(true) => tr!("（空闲时也不降频）"),
                            Some(false) => tr!("（空闲时仍会降频）"),
                            None => tr!("（空闲时可能不降频）"),
                        };
                        format!("{}{note}", tr!("最高性能优先"))
                    }
                    crate::nvapi::OPTIMAL_POWER => tr!("正常（默认）"),
                    0 => tr!("自适应"),
                    v => tr!("其他（{v}）", v),
                };
                line(&tr!("电源管理模式"), &mode);
                if m.frame_cap > 0 {
                    line(&tr!("最大帧速率"), &format!("{} FPS", m.frame_cap));
                }
                if m.shader_cache_unlimited {
                    line(&tr!("着色器缓存大小"), &tr!("无限制（已占 {size}）", size = util::fmt_size(m.shader_cache_bytes)));
                }
            }
        } else if let Some(l) = &g.link {
            line(&tr!("总线"), &gpu_link_text(l));
        }
        if let Some(on) = g.hw_sched {
            line(&tr!("硬件加速 GPU 计划"), &if on { tr!("已开启") } else { tr!("已关闭") });
        }
        if let Some(on) = g.rebar {
            let size = crate::util::fmt_size(g.bar);
            line("Resizable BAR", &if on { tr!("已开启（{size} 窗口）", size) } else { tr!("未开启（{size} 窗口）", size) });
        }
    }
    for n in &h.npus {
        line("", "");
        line("NPU", &n.name);
        line(&tr!("驱动"), &format!("{} {} {}", n.provider, n.driver_version, n.driver_date));
        line(&tr!("硬件 ID"), &n.device_id);
    }
    for d in &h.displays {
        line("", "");
        line(&tr!("显示器"), if d.name.is_empty() { &d.connection } else { &d.name });
        line(&tr!("分辨率"), &tr!("{w} × {h}，{hz} Hz（这个分辨率最高 {max} Hz）", w = d.width, h = d.height, hz = d.refresh, max = d.max_refresh));
        if let Some(oc) = d.osd_overclock {
            line(&tr!("超频档"), &tr!("{oc} Hz（要先在显示器自己的菜单里打开）", oc));
        }
        if let Some(v) = d.vrr.filter(|v| v.possible) {
            line("G-SYNC", &if v.on { tr!("已开启") } else { tr!("支持，现在没有在用") });
        }
        if let Some(f) = d.freesync.filter(|f| f.supported) {
            line("FreeSync", &if f.enabled { tr!("已开启") } else { tr!("支持，没有打开") });
        }
        if let Some(x) = d.hdr {
            line("HDR", &if x.on { tr!("已开启（{n} 位色深）", n = x.bits) } else { tr!("支持，没有打开") });
        }
        line(&tr!("连接"), &tr!("{conn}，由 {gpu} 输出", conn = d.connection, gpu = d.gpu));
    }
    for b in &h.batteries {
        line("", "");
        line(&tr!("电池"), &[b.maker.as_str(), b.name.as_str(), b.chemistry_name.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" · "));
        if let Some(n) = b.health {
            line(&tr!("容量"), &tr!("充满 {full:.1} Wh，出厂设计 {design:.1} Wh（健康度 {n:.0}%）", full = b.full as f64 / 1000.0, design = b.design as f64 / 1000.0, n));
        }
        if b.no_wear_data {
            line(&tr!("容量"), &tr!("充满 {full:.1} Wh，和出厂设计一模一样、没有循环次数：可能是新电池，也可能是固件不报告电池损耗", full = b.full as f64 / 1000.0));
        }
        if let Some(c) = b.cycles {
            line(&tr!("充放电次数"), &c.to_string());
        }
    }
    for d in disks {
        line("", "");
        line(&tr!("硬盘"), &drive_text(d));
        line(&tr!("健康"), &d.health_text);
        line(&tr!("固件"), &d.firmware);
        if let Some(l) = &d.link {
            line(&tr!("总线"), &tr!("{now}（最高 {max}）", now = l.now, max = l.max));
        }
        if let Some(l) = d.life_left {
            line(&tr!("寿命剩余"), &format!("{l}%"));
        }
        if let Some(h) = d.power_on_hours {
            line(&tr!("通电时间"), &tr!("{n} 小时", n = h));
        }
        if let Some(w) = d.written {
            line(&tr!("已写入"), &gb(w));
        }
    }
    // the known-defect list: only entries this PC has hardware for
    for k in h.known.iter().filter(|k| k.state != "none") {
        let state = match k.state.as_str() {
            "bad" => tr!("受影响"),
            "unknown" => tr!("无法判断"),
            "fixed" => tr!("已修复"),
            _ => tr!("不受影响"),
        };
        line("", "");
        line(&tr!("已知问题"), &k.title);
        // without a device the list of drives couldn't be read: the detail says so
        line(&tr!("本机"), &format!("{} · {state}", if k.device.is_empty() { &k.detail } else { &k.device }));
        line(&tr!("来源"), &format!("{} {}", k.source, k.url));
    }
    format!("{}\n{}\n{r}", tr!("机灵 RigWise 硬件报告"), "=".repeat(40))
}

#[cfg(test)]
mod tests {
    /// One generation down with every lane gets the usual causes (the 9800X3D's RX 9070 XT on a PCIe 4.0
    /// riser); fewer lanes or a bigger drop keep the bare "max".
    #[test]
    fn gpu_link_one_generation_down() {
        let l = |g, w| crate::pcie::Link::new(g, w, 5, 16).unwrap();
        let riser = super::gpu_link_text(&l(4, 16));
        assert!(riser.starts_with("PCIe 4.0 x16（显卡支持 PCIe 5.0 x16") && riser.contains("转接线只到 PCIe 4.0") && riser.contains("x16 下性能"), "{riser}");
        assert_eq!(super::gpu_link_text(&l(4, 8)), "PCIe 4.0 x8（最高 PCIe 5.0 x16）");
        assert_eq!(super::gpu_link_text(&l(3, 16)), "PCIe 3.0 x16（最高 PCIe 5.0 x16）");
        assert_eq!(super::gpu_link_text(&l(5, 16)), "PCIe 5.0 x16（最高 PCIe 5.0 x16）");
        let x8 = super::gpu_link_text(&crate::pcie::Link::new(4, 8, 5, 8).unwrap());
        assert!(x8.contains("只到 PCIe 4.0") && !x8.contains("x16 下"), "{x8}");
    }

    /// A module SMBIOS calls "Unknown" gets its maker from a part number in that brand's own format.
    #[test]
    fn maker_from_the_part_number() {
        assert_eq!(super::part_maker("F5-8000J4048G24G"), "G.Skill 芝奇"); // the 9800X3D's sticks
        assert_eq!(super::part_maker("KF560C36-32"), "Kingston 金士顿");
        assert_eq!(super::part_maker("CMH32GX5M2B6000C30"), "Corsair 海盗船");
        assert_eq!(super::part_maker("F5-"), ""); // no speed in it: not G.Skill's format
        assert_eq!(super::part_maker("M425R1GB4BB0-CWM0D"), ""); // Samsung's own numbers name no brand here
        assert_eq!(super::part_maker(""), "");
    }

    #[test]
    fn capacities_in_whole_gigabytes() {
        let g = 1073741824u64;
        assert_eq!(super::cap_size(32 * g), "32 GB");
        assert_eq!(super::cap_size(128 * g), "128 GB");
        assert_eq!(super::cap_size(32 * g - 256 * 1048576), "31.75 GB"); // what Windows gets of 32 GB
    }

    /// No empty place in the line of a drive whose type Windows doesn't know: two USB sticks read
    /// "（USB，，29.30 GB）" (COLORFUL X870E, 2026-12-24).
    #[test]
    fn report_drive_line() {
        let d = |removable, media: &str| crate::disk::Disk { model: "UDisk".into(), bus: "USB".into(), media: media.into(), size_text: "7.46 GB".into(), removable, ..Default::default() };
        let r = super::report(&super::HwInfo::default(), &[d(true, ""), d(false, ""), d(false, "SSD")]);
        for want in ["UDisk（USB，U 盘 / 存储卡，7.46 GB）", "UDisk（USB，7.46 GB）", "UDisk（USB，SSD，7.46 GB）"] {
            assert!(r.contains(want), "{want}: {r}");
        }
    }
    #[test]
    fn report_names_session_peak() {
        // 13900KS: the read at start shares the CPU with the start-up scans, the monitor saw more
        let mut h = super::HwInfo::default();
        h.cpu.base_mhz = 3200;
        h.cpu.max_mhz = 5518;
        h.cpu.p_max_mhz = 5518;
        h.cpu.e_max_mhz = 4300;
        h.cpu.p_peak_mhz = 5817;
        h.cpu.e_peak_mhz = 4590;
        let r = super::report(&h, &[]);
        assert!(r.contains("5817") && r.contains("4590"), "{r}");
        h.cpu.p_peak_mhz = 5540;
        h.cpu.e_peak_mhz = 4300;
        assert!(!super::report(&h, &[]).contains("5540"));
    }

    #[test]
    fn vram_as_sold() {
        // RTX 5070: Windows 11.66 GB, NVML 11.94 GB, sold as 12 GB
        assert_eq!(vram_text(12_523_143_168), "12 GB");
        assert_eq!(vram_text(12_820_938_752), "12 GB");
        assert_eq!(vram_text(25_769_803_776 - (400 << 20)), "24 GB");
        // integrated graphics' small dedicated memory stays exact
        assert_eq!(vram_text(512 << 20), crate::util::fmt_size(512 << 20));
    }

    #[test]
    fn identical_cards_numbered_by_bus() {
        // the 9700X workstation: three RTX 5060 Ti that DXGI lists as bus 9, 1, 3 next to the APU's graphics
        let c = |n: &str, b: Option<u32>| (n.to_string(), b);
        let names = super::number_twins(&[c("RTX 5060 Ti", Some(9)), c("AMD Radeon(TM) Graphics", Some(0x7c)), c("RTX 5060 Ti", Some(1)), c("RTX 5060 Ti", Some(3))]);
        assert_eq!(names, ["RTX 5060 Ti #3", "AMD Radeon(TM) Graphics", "RTX 5060 Ti #1", "RTX 5060 Ti #2"]);
        // a card without a bus number goes last; different cards keep their names
        assert_eq!(super::number_twins(&[c("A", None), c("A", Some(5)), c("B", None)]), ["A #2", "A #1", "B"]);
        // one card, listed again for the virtual displays it draws; a card without a bus of its own stays
        assert_eq!(super::mirrors(&[c("A", None), c("A", Some(5)), c("A", None), c("B", None), c("A", Some(6))]), [true, false, true, false, false]);
        assert_eq!(super::mirrors(&[c("A", None), c("A", None)]), [false, false]);
    }

    #[test]
    fn kernel_power_events() {
        // two events as wevtutil prints them, newest first; the older one followed a blue screen
        let x = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Microsoft-Windows-Kernel-Power'/><EventID>41</EventID><TimeCreated SystemTime='2026-12-13T06:24:55.0288434Z'/></System><EventData><Data Name='BugcheckCode'>0</Data><Data Name='BugcheckParameter1'>0x0</Data></EventData></Event>\
                 <Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><TimeCreated SystemTime='2026-12-11T21:12:50.8707857Z'/></System><EventData><Data Name='BugcheckCode'>278</Data></EventData></Event>";
        let super::Restarts { n, bsod, last, stops, held, .. } = super::parse_kp41(x, true);
        assert_eq!((n, bsod, held), (2, 1, 0));
        assert_eq!(last.unwrap().to_rfc3339(), "2026-12-13T06:24:55+00:00");
        assert_eq!(stops.iter().map(|s| (s.1, s.2)).collect::<Vec<_>>(), [(0x116, [0, 0, 0, 0])]);
        assert_eq!(super::parse_kp41("", true), super::Restarts::default());
        // no blue screen: the power button held down, power lost in Modern Standby and in S3
        let on = |modern: bool, data: &str| {
            let d: String = data.split(';').filter_map(|p| p.split_once('=')).map(|(k, v)| format!("<Data Name='{k}'>{v}</Data>")).collect();
            let r = super::parse_kp41(&format!("<Event x><System><TimeCreated SystemTime='2026-12-13T06:24:55.0Z'/></System><EventData>{d}</EventData></Event>"), modern);
            assert_eq!(r.held_last.is_some(), r.held > 0);
            (r.n, r.held)
        };
        let ev = |data: &str| on(true, data);
        assert_eq!(ev("BugcheckCode=0;SleepInProgress=0;PowerButtonTimestamp=0;ConnectedStandbyInProgress=false;LongPowerButtonPressDetected=false"), (1, 0));
        assert_eq!(ev("BugcheckCode=0;SleepInProgress=0;PowerButtonTimestamp=134102345678901234"), (0, 1));
        assert_eq!(ev("BugcheckCode=0;SleepInProgress=0;PowerButtonTimestamp=0;LongPowerButtonPressDetected=true"), (0, 1));
        assert_eq!(ev("BugcheckCode=0;SleepInProgress=0;ConnectedStandbyInProgress=true"), (0, 0));
        assert_eq!(ev("BugcheckCode=0;SleepInProgress=4"), (0, 0));
        // the Colorful X870E bench, S3 only, 2026-12-24: frozen with the screen off, never asleep
        let bench = "BugcheckCode=0;SleepInProgress=0;PowerButtonTimestamp=0;ConnectedStandbyInProgress=true;CsEntryScenarioInstanceId=13";
        assert_eq!((on(false, bench), on(true, bench)), ((1, 0), (0, 0)));
        assert_eq!(on(false, "BugcheckCode=0;SleepInProgress=4;ConnectedStandbyInProgress=true"), (0, 0));
        assert_eq!(ev("BugcheckCode=278;ConnectedStandbyInProgress=true;PowerButtonTimestamp=134102345678901234"), (1, 0));
        // the 13900KS test PC's blue screen of 2026-12-15 (the event's own parameter format)
        let x = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><TimeCreated SystemTime='2026-12-15T11:41:20.1234567Z'/></System><EventData><Data Name='BugcheckCode'>80</Data><Data Name='BugcheckParameter1'>0xfffff80761685a40</Data><Data Name='BugcheckParameter2'>0x10</Data><Data Name='BugcheckParameter3'>0xfffff807e1685a40</Data><Data Name='BugcheckParameter4'>0x2</Data></EventData></Event>";
        let stops = super::parse_kp41(x, true).stops;
        assert_eq!(stops[0].1, 0x50);
        assert_eq!(stops[0].2, [0xfffff80761685a40, 0x10, 0xfffff807e1685a40, 0x2]);
        assert!(super::bit_flip(0x50, &stops[0].2));
        // 0x1000007E, as the event of the 7700X has it
        let stops = super::parse_kp41(&x.replace(">80<", ">268435582<"), true).stops;
        assert_eq!(super::stop_text(stops[0].1), "0x7E SYSTEM_THREAD_EXCEPTION_NOT_HANDLED");
        assert_eq!((super::plain_code(0x100000D1), super::plain_code(0xC000021A), super::plain_code(0x1A1)), (0xD1, 0xC000021A, 0x1A1));
        // a read (not a fetch), the same address, or a few bytes on across a page: no bit flip
        assert!(!super::bit_flip(0x50, &[0xfffff80761685a40, 0x0, 0xfffff807e1685a40, 0x2]));
        assert!(!super::bit_flip(0x50, &[0xfffff807e1685a40, 0x10, 0xfffff807e1685a40, 0x2]));
        assert!(!super::bit_flip(0x50, &[0xfffff807e1686000, 0x10, 0xfffff807e1685ff8, 0x2]));
        assert!(!super::bit_flip(0x50, &[0xfffff807e1685a48, 0x10, 0xfffff807e1685a40, 0x2]));
        // 0xD1 executing at a flipped address; 0xD1 reading data is not judged
        assert!(super::bit_flip(0xD1, &[0xfffff80461685a40, 0x2, 0x8, 0xfffff80461605a40]));
        assert!(!super::bit_flip(0xD1, &[0xfffff80461685a40, 0x2, 0x0, 0xfffff80461605a40]));
        assert_eq!(super::stop_name(0x50), Some("PAGE_FAULT_IN_NONPAGED_AREA"));
    }

    #[test]
    fn runtime_crash_events() {
        let ev = |t: &str, app: &str, module: &str, code: &str| format!("<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Application Error'/><EventID>1000</EventID><TimeCreated SystemTime='{t}'/></System><EventData><Data Name='AppName'>{app}</Data><Data Name='ModuleName'>{module}</Data><Data Name='ExceptionCode'>{code}</Data><Data Name='FaultingOffset'>0000000000012b63</Data></EventData></Event>");
        // newest first, as on the 13900KS test PC
        let x = [
            ev("2026-12-16T18:50:01.1Z", "MSIAfterburner.exe", "mfc140.dll", "c0000005"),
            ev("2026-12-14T22:44:10.1Z", "mscorsvw.exe", "clr.dll", "c0000005"),
            ev("2026-12-13T08:10:02.1Z", "mscorsvw.exe", "clr.dll", "c0000409"),
            ev("2026-12-13T08:09:02.1Z", "mscorsvw.exe", "clr.dll", "c0000005"),
            ev("2026-12-10T22:44:10.1Z", "powershell.exe", "clr.dll", "c0000005"),
            ev("2026-12-02T10:00:00.1Z", "sdkbrowser.exe", "ucrtbase.dll", "c0000409"),
            ev("2026-11-25T19:12:00.1Z", "DSAUpdateService.exe", "coreclr.dll", "c0000005"),
        ]
        .concat();
        let (n, apps, last) = super::parse_runtime_crashes(&x);
        assert_eq!(n, 4);
        assert_eq!(apps, ["mscorsvw.exe", "powershell.exe", "DSAUpdateService.exe"]);
        assert_eq!(last.unwrap().to_rfc3339(), "2026-12-14T22:44:10+00:00");
        assert_eq!(super::parse_runtime_crashes(""), (0, vec![], None));
        // the fan tools among them, newest first: MSI Afterburner's own crashes (13900KS)
        let t = super::parse_tool_crashes(&[ev("2026-12-15T16:03:00", "MSIAfterburner.exe", "mfc140.dll", "c0000005"), ev("2026-12-14T11:33:00", "MSIAfterburner.exe", "mfc140.dll", "c0000005"), ev("2026-12-13T10:00:00", "powershell.exe", "clr.dll", "c0000005")].concat());
        // Windows 10: the same fields without names
        let old = |app: &str, module: &str, code: &str| format!("<Event x><System><EventID>1000</EventID><TimeCreated SystemTime='2026-12-14T22:44:10.1Z'/></System><EventData><Data>{app}</Data><Data>4.8.0.0</Data><Data>5f7e</Data><Data>{module}</Data><Data>4.8.0.0</Data><Data/><Data>{code}</Data><Data>12b60</Data><Data>1a2c</Data><Data>01d</Data><Data>C:\\x\\{app}</Data></EventData></Event>");
        let x = old("powershell.exe", "clr.dll", "c0000005");
        assert_eq!(super::crash_field(&x, "AppPath"), "C:\\x\\powershell.exe");
        assert_eq!(super::parse_runtime_crashes(&x).1, ["powershell.exe"]);
        assert_eq!(super::parse_tool_crashes(&old("MSIAfterburner.exe", "mfc140.dll", "c0000005"))[0].name, "MSI Afterburner");
        assert!(t.len() == 1 && t[0].name == "MSI Afterburner" && t[0].count == 2 && !t[0].last.is_empty(), "{t:?}");
    }

    #[test]
    fn ccd_layout_and_vcache() {
        assert_eq!(super::ranges(&[0, 1, 2, 3, 4, 5, 6, 7]), "0–7");
        assert_eq!(super::ranges(&[0, 2, 3, 9]), "0, 2–3, 9");
        assert_eq!(super::ranges(&[]), "");
        let d = |kb: u32| super::L3Domain { size_kb: kb, ..Default::default() };
        // Ryzen 9 7950X3D: 96 MB on CCD 1, 32 MB on CCD 2
        let mut v = vec![d(98304), d(32768)];
        super::mark_vcache(&mut v, "AMD Ryzen 9 7950X3D 16-Core Processor");
        assert_eq!(v.iter().map(|x| x.vcache).collect::<Vec<_>>(), [true, false]);
        // 9950X3D2-style parts with the cache on both CCDs, and a 7800X3D
        let mut v = vec![d(98304), d(98304)];
        super::mark_vcache(&mut v, "AMD Ryzen 9 9950X3D2");
        assert!(v.iter().all(|x| x.vcache));
        let mut v = vec![d(98304)];
        super::mark_vcache(&mut v, "AMD Ryzen 7 7800X3D 8-Core Processor");
        assert!(v[0].vcache);
        // CPUID leaf 1: Ryzen 7 3700X, 9800X3D, i9-13900KS
        assert_eq!((super::family_model(0x0087_0F10), super::family_model(0x00B4_0F40), super::family_model(0x000B_0671)), ((0x17, 0x71), (0x1A, 0x44), (6, 0xB7)));
        // several L3s in one die: 3700X, 4700G, HX 370; one per CCD: 5950X, 7950X, 9950X, Strix Halo
        assert!([(0x17, 0x71), (0x17, 0x60), (0x1A, 0x24)].iter().all(|&(f, m)| super::l3_per_ccx(f, m)));
        assert!([(0x19, 0x21), (0x19, 0x61), (0x1A, 0x44), (0x1A, 0x70)].iter().all(|&(f, m)| !super::l3_per_ccx(f, m)));
        // a plain 7950X: two 32 MB CCDs, no V-Cache
        let mut v = vec![d(32768), d(32768)];
        super::mark_vcache(&mut v, "AMD Ryzen 9 7950X 16-Core Processor");
        assert!(v.iter().all(|x| !x.vcache));
        // amd3dvcache: DefaultType 0 + GameMode Type 1 is AMD's shipped setting
        assert!(super::x3d_summary(Some(0), Some(1)).contains("游戏模式"));
        assert!(super::x3d_summary(Some(1), None).contains("所有程序"));
        assert_eq!(super::x3d_summary(None, None), "");
    }

    #[test]
    fn install_date_after_feature_updates() {
        // this PC: installed 2023-09-19, then 23H2 → 25H2 → 26H2 (InstallDate reset each time)
        let (first, up) = super::install_dates(1797155795, &[1764702019, 1739499604, 1695189108]);
        assert_eq!((first, up), (1695189108, Some(1797155795)));
        assert_eq!(super::install_dates(1695189108, &[]), (1695189108, None));
        assert_eq!(super::install_dates(1695189108, &[1695189108 - 3600]), (1695189108 - 3600, None));
        assert_eq!(super::install_dates(0, &[]), (0, None));
    }

    #[test]
    fn channels() {
        use super::channel_text as c;
        assert_eq!(c(0, None), "");
        assert!(c(1, None).starts_with("单条"));
        assert_eq!(c(4, None), "4 条"); // unknown: don't guess "双通道"
        assert_eq!(c(4, Some(2)), "4 条（双通道）");
        assert!(c(2, Some(1)).contains("同一个通道"));
        assert_eq!(c(8, Some(4)), "8 条（4 通道）");
    }

    use super::*;

    #[test]
    fn smbios_strings() {
        // header (8 bytes) + type 0 with 2 strings + type 2 with no strings + end
        let mut t = vec![0u8, 3, 4, 0, 0, 0, 0, 0];
        let mut body = vec![0u8, 0x12, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        body.extend_from_slice(b"AMI\0v1.0\0\0");
        body.extend_from_slice(&[2, 8, 1, 0, 0, 0, 0, 0, 0, 0]);
        body.extend_from_slice(&[127, 4, 2, 0, 0, 0]);
        let len = body.len() as u32;
        t[4..8].copy_from_slice(&len.to_le_bytes());
        t.extend(body);
        let sm = parse_smbios(&t);
        assert_eq!(sm.len(), 3);
        assert_eq!(sm[0].st(0x04), "AMI");
        assert_eq!(sm[0].st(0x05), "v1.0");
        assert_eq!(sm[1].ty, 2);
        assert_eq!(sm[2].ty, 127);
    }

    #[test]
    fn makers() {
        assert_eq!(mem_maker("80CE"), "Samsung 三星");
        assert_eq!(mem_maker("029E0000"), "Corsair 海盗船");
        assert_eq!(mem_maker("Kingston"), "Kingston");
        assert_eq!(real("To Be Filled By O.E.M.".into()), "");
    }

    #[test]
    fn channels_from_slot_names() {
        let c = |v: &[(&str, &str)]| smbios_channels(&v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>());
        // the 13900KS's ROG STRIX Z690-A D4: 4 × DDR4, two per controller
        let z690 = [("Controller0-ChannelA-DIMM0", "BANK 0"), ("Controller0-ChannelA-DIMM1", "BANK 0"), ("Controller1-ChannelA-DIMM0", "BANK 0"), ("Controller1-ChannelA-DIMM1", "BANK 0")];
        assert_eq!(c(&z690), Some(2));
        // two sticks on one controller: one channel
        assert_eq!(c(&z690[..2]), Some(1));
        assert_eq!(c(&[("ChannelA-DIMM0", "BANK 0"), ("ChannelB-DIMM0", "BANK 2")]), Some(2));
        // BIOSTAR X870E VALKYRIE: the channel only in the bank locator
        assert_eq!(c(&[("DIMM 1", "P0 CHANNEL A"), ("DIMM 1", "P0 CHANNEL B")]), Some(2));
        // no channel named, or not a channel letter
        assert_eq!(c(&[("DIMM0", "BANK 0"), ("DIMM0", "BANK 2")]), None);
        assert_eq!(c(&[("DIMM_A1", "BANK 0"), ("ChannelA-DIMM0", "BANK 0")]), None);
        assert_eq!(c(&[("CHANNEL ALPHA", "")]), None);
        assert_eq!(c(&[]), None);
        assert_eq!(channel_text(4, c(&z690)), "4 条（双通道）");
    }

    #[test]
    fn duplicate_slot_names() {
        let p = |v: &[(&str, &str)]| slot_names(&v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>());
        // BIOSTAR X870E VALKYRIE: both modules are "DIMM 1"
        assert_eq!(p(&[("DIMM 1", "P0 CHANNEL A"), ("DIMM 1", "P0 CHANNEL B")]), ["通道 A · DIMM 1", "通道 B · DIMM 1"]);
        // already unique: keep the firmware's names
        assert_eq!(p(&[("Controller0-ChannelA-DIMM1", "BANK 0"), ("Controller1-ChannelA-DIMM1", "BANK 0")]), ["Controller0-ChannelA-DIMM1", "Controller1-ChannelA-DIMM1"]);
        // duplicate without a channel in the bank locator: put the bank locator in front
        assert_eq!(p(&[("DIMM0", "BANK 0"), ("DIMM0", "BANK 2")]), ["BANK 0 · DIMM0", "BANK 2 · DIMM0"]);
        // nothing to tell them apart: unchanged
        assert_eq!(p(&[("DIMM 1", ""), ("DIMM 1", "")]), ["DIMM 1", "DIMM 1"]);
    }

    #[test]
    fn spd_slots_from_serials() {
        use crate::spd::Spd;
        // ASUS G513QY: one SO-DIMM per channel at SMBus 0x50 / 0x51
        let m = |slot: &str, serial: &str| Module { slot: slot.into(), serial: serial.into(), ..Default::default() };
        let modules = [m("通道 A · DIMM 0", "1111AAAA"), m("通道 B · DIMM 0", "2222BBBB")];
        let s = |addr: u8, slot: &str, serial: &str| Spd { addr, slot: slot.into(), serial: serial.into(), ..Default::default() };
        let mut spd = [s(0x50, "A1", "1111AAAA"), s(0x51, "A2", "2222bbbb"), s(0x52, "B1", "00000000"), s(0x53, "B2", "12345678")];
        name_spd_slots(&mut spd, &modules);
        let slots: Vec<&str> = spd.iter().map(|x| x.slot.as_str()).collect();
        assert_eq!(slots, ["通道 A · DIMM 0", "通道 B · DIMM 0", "B1", "B2"]);
        // the same serial twice in SMBIOS: keep the guess
        let mut one = [s(0x50, "A1", "1111AAAA")];
        name_spd_slots(&mut one, &[m("DIMM 0", "1111AAAA"), m("DIMM 1", "1111AAAA")]);
        assert_eq!(one[0].slot, "A1");
    }

    #[test]
    fn intel_igpu_by_model() {
        for (name, model, has) in [
            ("13th Gen Intel(R) Core(TM) i9-13900KS", 0xB7, true), // the test PC
            ("13th Gen Intel(R) Core(TM) i7-13700KF", 0xB7, false),
            ("12th Gen Intel(R) Core(TM) i5-12400F", 0x97, false),
            ("12th Gen Intel(R) Core(TM) i5-12400", 0x97, true),
            ("Intel(R) Core(TM) i5-10400F CPU @ 2.90GHz", 0xA5, false),
            ("Intel(R) Core(TM) i9-9900KS CPU @ 4.00GHz", 0x9E, true),
            ("Intel(R) Core(TM) Ultra 7 265K", 0xC6, true),
            ("Intel(R) Core(TM) Ultra 7 265KF", 0xC6, false),
            ("Intel(R) Core(TM) i9-10980XE CPU @ 3.00GHz", 0x55, false), // HEDT: none
            ("Intel(R) Xeon(R) E-2288G CPU @ 3.70GHz", 0x9E, false),
        ] {
            assert_eq!(intel_desktop_igpu(name, model, false), has, "{name}");
        }
        assert!(!intel_desktop_igpu("11th Gen Intel(R) Core(TM) i7-11800H @ 2.30GHz", 0x8D, true));
    }

    #[test]
    fn dragon_range_is_not_raphael() {
        assert_eq!(codename("AuthenticAMD", 0x19, 0x61), "Raphael (Zen 4)");
        assert_eq!(mobile_codename("AuthenticAMD", 0x19, 0x61, mobile_cpu("AMD Ryzen 9 7945HX with Radeon Graphics", "FL1")), Some("Dragon Range (Zen 4)"));
        assert_eq!(mobile_codename("AuthenticAMD", 0x19, 0x61, mobile_cpu("AMD Ryzen 9 7950X3D 16-Core Processor", "AM5")), None);
        assert_eq!(mobile_codename("AuthenticAMD", 0x1A, 0x44, mobile_cpu("AMD Ryzen 9 9955HX3D 16-Core Processor", "FL1")), Some("Fire Range (Zen 5)"));
        assert_eq!(mobile_codename("AuthenticAMD", 0x1A, 0x44, mobile_cpu("AMD Ryzen 7 9800X3D 8-Core Processor", "AM5")), None);
        assert_eq!(mobile_codename("AuthenticAMD", 0x19, 0x75, true), None);
    }

    #[test]
    fn mobile_cpus() {
        for (name, socket) in [
            ("AMD Ryzen 9 5980HX with Radeon Graphics", "FP6"), // the test laptop
            ("AMD Ryzen 9 5980HX with Radeon Graphics", ""),
            ("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics", "Other"),
            ("AMD Ryzen 9 7945HX3D with Radeon Graphics", "FL1"),
            ("AMD Ryzen AI 9 HX 370 w/ Radeon 890M", ""),
            ("AMD Ryzen 5 7520U with Radeon Graphics", ""),
            ("13th Gen Intel(R) Core(TM) i9-13980HX", "U3E1"),
            ("Intel(R) Core(TM) i9-8950HK CPU @ 2.90GHz", ""),
            ("Intel(R) Core(TM) i7-1065G7 CPU @ 1.30GHz", ""),
            ("12th Gen Intel(R) Core(TM) i5-1240P", ""),
            ("Intel(R) Core(TM) Ultra 7 155H", ""),
            ("Intel(R) Core(TM) Ultra 7 258V", ""),
            ("Intel(R) Core(TM) i7-4720HQ CPU @ 2.60GHz", ""),
            ("Intel(R) N100", ""),
            ("Intel(R) Core(TM) i3-N305", ""),
            ("Some CPU", "FCBGA1744"),
        ] {
            assert!(mobile_cpu(name, socket), "{name} / {socket}");
        }
        for (name, socket) in [
            ("13th Gen Intel(R) Core(TM) i9-13900KS", "LGA1700"),
            ("12th Gen Intel(R) Core(TM) i5-12400F", "LGA1700"),
            ("Intel(R) Core(TM) i5-6500T CPU @ 2.50GHz", "U3E1"),
            ("Intel(R) Core(TM) Ultra 9 285K", "LGA1851"),
            ("Intel(R) Xeon(R) CPU E5-2680 v4 @ 2.40GHz", "Socket 0"),
            ("AMD Ryzen 9 7950X3D 16-Core Processor", "AM5"),
            ("AMD EPYC 4565P 16-Core Processor", "AM5"),
            ("AMD Ryzen 7 8700G w/ Radeon 780M Graphics", "AM5"),
            ("AMD Ryzen 5 5600G with Radeon Graphics", "AM4"),
            ("AMD Ryzen 5 PRO 5650GE with Radeon Graphics", "AM4"),
            ("AMD Ryzen Threadripper 3970X 32-Core Processor", "sTRX4"),
            ("AMD Ryzen AI 7 450G w/ Radeon 860M", "AM5"),
            ("AMD Ryzen AI 5 PRO 440GE w/ Radeon 840M", ""),
            ("", ""),
        ] {
            assert!(!mobile_cpu(name, socket), "{name} / {socket}");
        }
    }

    #[test]
    fn laptop_or_desktop() {
        let v = |h: FormHints| laptop_verdict(&h).0;
        let mobile = FormHints { mobile_cpu: true, mobile_memory: true, ..Default::default() };
        // the test laptop (ASUS ROG Strix G513QY): Notebook, battery, FP6, SO-DIMM
        let (yes, why) = laptop_verdict(&FormHints { chassis: 0x0A, battery: true, lid: true, pm_mobile: true, ..mobile.clone() });
        assert!(yes);
        assert!(why.starts_with("SMBIOS 机箱类型：笔记本；有内置电池"), "{why}");
        for c in [0x08, 0x09, 0x0E, 0x1E, 0x1F, 0x20, 0x8A] {
            assert!(v(FormHints { chassis: c, ..Default::default() }), "chassis {c:#x}");
        }
        // desktops: the chassis decides, a UPS never counts as a battery (power_hints drops it)
        assert!(!v(FormHints { chassis: 0x03, ..Default::default() }));
        assert!(!v(FormHints { chassis: 0x07, battery: true, ..Default::default() }));
        assert!(!v(FormHints { chassis: 0x0D, mobile_cpu: true, ..Default::default() })); // all-in-one
        assert!(!v(FormHints { chassis: 0x23, ..mobile.clone() })); // mini PC with a laptop CPU
        // laptop firmware that kept the default "Desktop" type
        assert!(v(FormHints { chassis: 0x03, battery: true, lid: true, ..mobile.clone() }));
        assert!(!v(FormHints { chassis: 0x03, battery: true, ..mobile.clone() }));
        // no usable chassis type: a battery or lid plus a mobile platform
        for c in [0x00, 0x01, 0x02, 0x7F] {
            assert!(v(FormHints { chassis: c, battery: true, mobile_cpu: true, ..Default::default() }));
            assert!(v(FormHints { chassis: c, lid: true, pm_mobile: true, ..Default::default() }));
            assert!(v(FormHints { chassis: c, lid: true, battery: true, ..Default::default() }));
            assert!(!v(FormHints { chassis: c, battery: true, ..Default::default() }));
            assert!(!v(FormHints { chassis: c, ..mobile.clone() }));
        }
        assert_eq!(laptop_verdict(&FormHints::default()), (false, String::new()));
    }

    #[test]
    fn chassis_from_smbios() {
        // header + type 3 (manufacturer string, chassis type 0x0A at offset 5) + end
        let mut t = vec![0u8, 3, 4, 0, 0, 0, 0, 0];
        let mut body = vec![3u8, 0x0D, 0x30, 0, 1, 0x0A, 0, 0, 0, 0, 0, 0, 0];
        body.extend_from_slice(b"ASUSTeK COMPUTER INC.\0\0");
        body.extend_from_slice(&[127, 4, 3, 0, 0, 0]);
        t[4..8].copy_from_slice(&(body.len() as u32).to_le_bytes());
        t.extend(body);
        let sm = parse_smbios(&t);
        assert_eq!(chassis_type(&sm), 0x0A);
        assert_eq!(chassis_kind(chassis_type(&sm)).0, "笔记本");
        assert_eq!(chassis_type(&parse_smbios(&[])), 0);
        let m = |form_factor: u8, kind: &str| Module { form_factor, kind: kind.into(), ..Default::default() };
        assert!(mobile_memory(&[m(0x0D, "DDR4"), m(0x0D, "DDR4")]));
        assert!(mobile_memory(&[m(0x0B, "DDR5")]));
        assert!(mobile_memory(&[m(0, "LPDDR5")]));
        assert!(!mobile_memory(&[m(0x0D, "DDR4"), m(0x09, "DDR4")]));
        assert!(!mobile_memory(&[]));
    }

    /// Read-only, on a PC with an NVIDIA card whose fan a running tool drives (the 13900KS with MSI
    /// Afterburner's curve): pretends the hardware read happened before the tool was opened, as on
    /// 2026-12-19, and checks that `refresh_fans` finds the tool and the tip goes.
    #[test]
    #[ignore]
    fn live_refresh_fans() {
        let mut h = super::info();
        println!("read: {:?}", super::FanState::of(&h));
        assert!(h.fan_tool.is_some(), "no fan tool running with a fan under manual control");
        h.fan_tool = None;
        assert!(crate::tips::tips(&h, false).iter().any(|t| t.id == "6095a156"));
        assert!(super::refresh_fans(&mut h));
        println!("refreshed: {:?}", super::FanState::of(&h));
        assert!(h.fan_tool.is_some() && !crate::tips::tips(&h, false).iter().any(|t| t.id == "6095a156"));
        assert!(!super::refresh_fans(&mut h), "nothing changed the second time");
    }

    /// cargo test --lib live_is_laptop -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_is_laptop() {
        let t = std::time::Instant::now();
        let quick = super::is_laptop();
        println!("is_laptop {quick} in {:?}", t.elapsed());
        let b = super::info().board;
        println!("hardware page {} ({})", b.laptop, b.laptop_why);
        assert_eq!(quick, b.laptop);
    }

    /// cargo test --lib live_hw_timing -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_hw_timing() {
        use std::time::Instant;
        let lap = |name: &str, t: Instant| println!("{name:<14} {:>6} ms", t.elapsed().as_millis());
        let all = Instant::now();
        let t = Instant::now();
        let sm = super::smbios();
        lap("smbios", t);
        let t = Instant::now();
        let _ = super::ring0_info();
        lap("ring0_info", t);
        let t = Instant::now();
        let _ = super::memory(&sm);
        lap("memory", t);
        let t = Instant::now();
        let _ = super::cpu(&sm);
        lap("cpu", t);
        let t = Instant::now();
        let _ = super::board(&sm, String::new());
        lap("board", t);
        let t = Instant::now();
        let _ = super::me_firmware();
        lap("me_firmware", t);
        let t = Instant::now();
        let _ = super::power_hints();
        lap("power_hints", t);
        let t = Instant::now();
        let _ = crate::system::npus();
        lap("npus", t);
        let t = Instant::now();
        let _ = super::gpus();
        lap("gpus", t);
        let t = Instant::now();
        let _ = crate::startup::gpu_tuners();
        lap("gpu_tuners", t);
        let t = Instant::now();
        let _ = super::nv_power_mode();
        lap("nv_power_mode", t);
        let t = Instant::now();
        let _ = crate::display::displays();
        lap("displays", t);
        let t = Instant::now();
        let _ = super::os();
        lap("os", t);
        lap("sum", all);
        let t = Instant::now();
        let _ = super::info();
        lap("info()", t);
    }

    /// cargo test --lib live_me_firmware -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_me_firmware() {
        let t = std::time::Instant::now();
        println!("ME firmware {:?} ({} ms)", super::me_firmware(), t.elapsed().as_millis());
    }

    /// The B580 as Windows listed it before Intel's driver was in (COLORFUL X870E, 2026-12-25), and cards
    /// pci.ids has no name for.
    #[test]
    fn a_card_without_a_driver() {
        let g = super::without_driver(r"PCI\VEN_8086&DEV_E20B&SUBSYS_60201849&REV_00\6&81E8C03&0&00080009", Some(3)).unwrap();
        assert_eq!((g.name.as_str(), g.vendor.as_str(), g.chip.as_str(), g.arch.as_str(), g.bus), ("Intel Arc B580", "Intel", "Battlemage G21", "Battlemage (Xe2)", Some(3)));
        assert_eq!(g.pci, r"PCI\VEN_8086&DEV_E20B&SUBSYS_60201849&REV_00");
        assert!(g.no_driver && g.vram == 0 && g.driver.is_empty() && g.link.is_none() && g.rebar.is_none() && g.ids.contains("1849:6020"), "{g:?}");
        assert_eq!(super::without_driver(r"pci\ven_10de&dev_1f04&subsys_00000000&rev_a1\4&1", None).unwrap().name, "NVIDIA 显卡 10DE:1F04");
        assert_eq!(super::without_driver(r"PCI\VEN_1A03&DEV_2000\1", None).unwrap().name, "显卡 1A03:2000");
        assert!(super::without_driver(r"ROOT\BasicDisplay\0000", None).is_none());
    }

    #[test]
    fn rebar_from_window_size() {
        const MB: u64 = 1 << 20;
        const GB: u64 = 1 << 30;
        // RX 6800M in the ASUS G513QY (2026-12-17): the classic 256 MB window, 12 GB of video memory
        assert_eq!(rebar_on(256 * MB, 12 * GB), Some(false));
        // on: the window covers the video memory (a power of two, so 16 GB for 12 GB)
        assert_eq!(rebar_on(16 * GB, 12 * GB), Some(true));
        assert_eq!(rebar_on(8 * GB, 8 * GB), Some(true));
        // unknown window, or a small card where 256 MB is most of it anyway
        assert_eq!(rebar_on(0, 12 * GB), None);
        assert_eq!(rebar_on(256 * MB, 512 * MB), None);
    }

    /// `cargo test --lib live_gpu_bars -- --ignored --nocapture`: each adapter's largest window.
    #[test]
    #[ignore]
    fn live_gpu_bars() {
        for g in gpus() {
            println!("{}: vram {} MB, bar {} MB, rebar {:?}", g.name, g.vram >> 20, g.bar >> 20, g.rebar);
        }
    }

    #[test]
    #[ignore]
    fn live_hw() {
        let h = info();
        println!("{}", report(&h, &[]));
        println!("base {} MHz, bus {} MHz, TSC {:.1} MHz", h.cpu.base_mhz, h.cpu.bus_mhz, crate::clock::tsc_hz() / 1e6);
        println!("{:#?}", h.gpus);
        for oc in [false, true] {
            for t in crate::tips::tips(&h, oc) {
                println!("[{}|{}] {} — {} — {}", t.level, t.area, t.title, t.detail, t.how.join(" / "));
            }
            println!("----");
        }
    }
}
