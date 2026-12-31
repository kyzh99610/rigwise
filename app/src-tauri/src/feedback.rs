//! The feedback center (设置 → 反馈和支持): a diagnostic report for a GitHub issue, so hardware the
//! developers don't have can still be fixed from a report. It holds what RigWise read about the
//! hardware, its sensor back ends and their raw values, and nothing that names the person or this
//! PC: no computer name, Windows user name, profile path, memory serial number (masked in
//! `spd::dump`), MAC address or account SID. The window shows it before anything is copied or
//! saved; RigWise itself sends nothing anywhere: the person pastes it into GitHub's issue form, or
//! saves it to the desktop and sends the file to someone.

use crate::{disk, hw, sensors, system, tips, util};

/// What would point at this person or PC, cut from the report wherever it shows up.
pub struct Private {
    /// the computer name, the Windows user name and domain
    pub names: Vec<String>,
    /// C:\Users\<name>
    pub profile: String,
}

/// Words too common to cut out as a name: a user called "Admin" would otherwise blank every
/// "admin" in the report (the profile path is cut anyway).
const GENERIC: &[&str] = &[
    "user", "users", "admin", "administrator", "owner", "guest", "default", "public", "home", "pc", "workgroup", "desktop", "laptop", "computer",
    "windows", "system",
];

impl Private {
    pub fn here(h: &hw::HwInfo) -> Private {
        let mut names: Vec<String> = [h.os.computer.clone(), util::env("COMPUTERNAME"), util::env("USERNAME"), util::env("USERDOMAIN")]
            .into_iter()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect();
        names.sort();
        names.dedup();
        Private { names, profile: util::env("USERPROFILE") }
    }
}

/// Everything that goes into the report, read by the caller (`lib.rs::feedback_report`).
pub struct Parts<'a> {
    pub hw: &'a hw::HwInfo,
    pub disks: &'a [disk::Disk],
    pub tips: &'a [tips::Tip],
    pub problems: &'a [system::ProblemDevice],
    /// lists Windows didn't give this time, by name (drives, devices): a report without them would read
    /// like a PC with nothing wrong
    pub unread: &'a [String],
    pub snap: Option<&'a sensors::Snapshot>,
    /// `ring0::diagnostics()`: raw MSR, SPD (serials masked), memory controller, SMU and Super I/O
    /// registers, or why they couldn't be read
    pub ring0: &'a str,
    pub admin: bool,
    pub settings: &'a crate::settings::Settings,
    /// None in the short report, which leaves it out
    pub safety: Option<&'a crate::defender::Status>,
}

/// The report, already scrubbed.
pub fn report(p: &Parts, private: &Private) -> String {
    scrub(&build(p), private)
}

/// The short report for a forum post, already scrubbed: one page of plain text whose lines stay lines in
/// Markdown forums too.
pub fn forum(p: &Parts, private: &Private) -> String {
    scrub(&short(p), private)
}

/// One line for the issue form's hardware field: processor · board · graphics cards.
pub fn summary(h: &hw::HwInfo, private: &Private) -> String {
    let board = format!("{} {}", h.board.maker, h.board.product).trim().to_string();
    let gpus: Vec<&str> = h.gpus.iter().map(|g| g.name.as_str()).filter(|n| !n.is_empty()).collect();
    let parts: Vec<String> = [h.cpu.name.trim().to_string(), board, gpus.join(" + ")].into_iter().filter(|s| !s.is_empty()).collect();
    scrub(&parts.join(" · "), private)
}

fn build(p: &Parts) -> String {
    let yes_no = |b: bool| if b { tr!("是") } else { tr!("否") };
    let on_off = |b: bool| if b { tr!("开") } else { tr!("关") };
    let mut r = String::new();
    r.push_str(&tr!("机灵 RigWise 诊断报告"));
    r.push('\n');
    r.push_str(&tr!("已经去掉电脑名、Windows 用户名、用户文件夹路径、内存条序列号、网卡地址和账户 SID。"));
    r.push_str("\n\n");

    r.push_str(&format!("== {} ==\n", tr!("机灵")));
    r.push_str(&format!("  {}: {}\n", tr!("版本"), env!("CARGO_PKG_VERSION")));
    r.push_str(&format!("  {}: {}\n", tr!("管理员模式"), yes_no(p.admin)));
    r.push_str(&format!("  {}: {}\n", tr!("界面语言"), crate::i18n::current()));
    r.push_str(&format!("  {}: {}\n", tr!("底层传感器（设置）"), on_off(p.settings.ring0)));
    r.push_str(&format!("  {}: {}\n", tr!("在后台持续监测"), on_off(p.settings.background_monitor)));
    r.push('\n');

    // the hardware page's text report, without the computer name
    let mut h = p.hw.clone();
    h.os.computer.clear();
    r.push_str(&format!("== {} ==\n", tr!("电脑配置")));
    r.push_str(&hw::report(&h, p.disks));

    let tips: Vec<_> = p.tips.iter().filter(|x| x.level != "good").collect();
    if !tips.is_empty() {
        r.push_str(&format!("\n== {} ==\n", tr!("建议")));
        for x in tips {
            r.push_str(&format!("  · [{}] {}\n", x.area, x.title));
        }
    }

    if !p.unread.is_empty() {
        r.push_str(&format!("\n  {}: {}\n", tr!("没读到"), p.unread.join(&tr!("、"))));
    }

    if !p.problems.is_empty() {
        r.push_str(&format!("\n== {} ==\n", tr!("没有正常工作的设备")));
        for d in p.problems {
            r.push_str(&format!("  {}: {} {} ({})\n", d.name, d.code, d.meaning, d.hardware_id));
        }
    }

    if let Some(s) = p.safety {
        r.push_str(&format!("\n== {} ==\n{}", tr!("安全体检"), crate::defender::report_lines(s)));
    }

    r.push_str(&format!("\n== {} ==\n", tr!("实时读数")));
    match p.snap {
        None => r.push_str(&format!("  {}\n", tr!("实时监测没有在运行，这一节没有读数（打开“实时监控”页或设置里的“在后台持续监测”后再导出）。"))),
        Some(s) => {
            for n in missing(s) {
                r.push_str(&format!("  ! {n}\n"));
            }
            if s.bus_busy > 0 {
                let who = if s.bus_holders.is_empty() { tr!("不知道是哪个软件") } else { s.bus_holders.join(", ") };
                r.push_str(&format!("  ! {}\n", tr!("别的软件占着传感器总线已经 {n} 秒（{who}）", n = s.bus_busy, who)));
            }
            let mut group = "";
            for x in &s.readings {
                if x.group != group {
                    group = &x.group;
                    r.push_str(&format!("  [{group}]\n"));
                }
                let unit = if x.unit.is_empty() { String::new() } else { format!(" {}", x.unit) };
                let note = if x.note.is_empty() { String::new() } else { format!("  ({})", x.note) };
                r.push_str(&format!("    {}: {}{unit}  [{} … {}]{note}\n", x.label, num(x.value), num(x.min), num(x.max)));
            }
        }
    }

    r.push_str(&format!("\n== {} ==\n", tr!("底层传感器原始数据")));
    r.push_str(p.ring0);
    r
}

/// Up to three decimals, trailing zeros dropped.
fn num(v: f64) -> String {
    if !v.is_finite() {
        return "—".into();
    }
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

/// Which readings are missing and why, in the monitor page's words. Without the low-level driver its
/// reason covers the other two.
fn missing(s: &sensors::Snapshot) -> Vec<String> {
    if !s.ring0.is_empty() {
        // Windows' own energy meter gives the package power without the driver
        let power = s.readings.iter().any(|x| x.key == "cpu_pwr");
        return vec![if power { tr!("CPU 温度、风扇转速、内存温度：{reason}", reason = s.ring0) } else { tr!("CPU 温度、CPU 功耗、风扇转速、内存温度：{reason}", reason = s.ring0) }];
    }
    let mut v = Vec::new();
    if !s.fans_note.is_empty() {
        v.push(tr!("主板风扇转速：{note}", note = s.fans_note));
    }
    if !s.smu_note.is_empty() {
        v.push(tr!("SMU 传感器表：{note}", note = s.smu_note));
    }
    v
}

/// The live readings somebody who helps with a PC asks for: temperatures, power, load, clocks and fans.
fn telling(x: &crate::sensors::Reading) -> bool {
    let k = x.key.as_str();
    match x.unit.as_str() {
        // not: how far a card is from its limit, ACPI zones (often a fixed value), a drive's extra
        // sensors, averages, the per-kind core maxima beside the package temperature, and board inputs
        // without a name for this board (often nothing is connected to them)
        "°C" => !(k.ends_with("_margin") || x.label.contains("AUXTIN") || k.starts_with("tz_") || (k.starts_with("disk") && k.contains("_ts")) || k == "cpu_t_avg" || (k.starts_with("cpu_t") && k.ends_with("_max"))),
        "W" => k == "cpu_pwr" || k.ends_with("_tbp") || (k.ends_with("_pwr") && !k.starts_with("smu")),
        "%" => k == "cpu_util" || (k.ends_with("_util") && !k.starts_with("cpu")),
        "MHz" => k.ends_with("_clk") && !k.starts_with("cpu"),
        // also one that stands still (the board's empty headers never get here)
        "RPM" | "rpm" => true,
        _ => false,
    }
}

/// The short report's text. Every line starts with a dash: forums that read Markdown join plain lines.
fn short(p: &Parts) -> String {
    let h = p.hw;
    let mut r = format!("{}\n", tr!("机灵 RigWise 求助报告"));
    let dot = " · ";
    let join = |v: Vec<String>| v.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(dot);
    let some = |k: String, v: &str| if v.is_empty() { String::new() } else { format!("{k} {v}") };
    let mut line = |k: &str, v: String| {
        if !v.is_empty() {
            r.push_str(&format!("- {k}: {v}\n"));
        }
    };

    let c = &h.cpu;
    line(&tr!("处理器"), join(vec![c.name.clone(), if c.cores > 0 { hw::cores_text(c) } else { String::new() }, some(tr!("微码"), &c.microcode), some(tr!("功耗墙"), &hw::power_limits(&h.ring0))]));
    let b = &h.board;
    if b.laptop {
        line(&tr!("整机型号"), b.system.clone());
    }
    line(&tr!("主板"), join(vec![format!("{} {}", b.maker, b.product), some("BIOS".into(), format!("{} {}", b.bios_version, b.bios_date).trim()), some("AGESA".into(), if b.agesa.is_empty() { &h.bios.agesa_noted } else { &b.agesa })]));

    let m = &h.memory;
    let live = h.ring0.timings.as_ref().and_then(|t| t.channels.first().map(|c| format!("{} {}{}", tr!("实时时序"), c.t.short(), if t.gear.is_empty() { String::new() } else { format!(" {}", t.gear) }))).unwrap_or_default();
    line(&tr!("内存"), join(vec![hw::memory_total(m), m.channels.clone(), live]));
    // sticks of the same kind on one line, in the order of the slots
    let mut sticks: Vec<(String, usize)> = Vec::new();
    for x in &m.modules {
        let text = hw::module_text(x).trim().to_string();
        match sticks.iter_mut().find(|s| s.0 == text) {
            Some(s) => s.1 += 1,
            None => sticks.push((text, 1)),
        }
    }
    for (text, n) in sticks {
        line(&tr!("内存条"), format!("{n} × {text}"));
    }

    for g in &h.gpus {
        if g.no_driver {
            line(&tr!("显卡"), join(vec![g.name.clone(), tr!("还没装驱动")]));
            continue;
        }
        let link = match (&g.nv, &g.link) {
            (Some(n), _) if !n.pcie_now.is_empty() => tr!("{now}（最高 {max}）", now = n.pcie_now, max = n.pcie_max),
            (_, Some(l)) => tr!("{now}（最高 {max}）", now = l.now, max = l.max),
            _ => String::new(),
        };
        let vram = hw::vram_text(g.nv.as_ref().map(|n| n.mem_total).filter(|m| *m > 0).unwrap_or(g.vram));
        line(&tr!("显卡"), join(vec![g.name.clone(), vram, some(tr!("驱动"), &g.driver), link]));
    }
    // a stick or a card someone left in says nothing about the PC
    for d in p.disks.iter().filter(|d| !d.removable) {
        let life = d.life_left.map(|l| format!("{} {l}%", tr!("寿命剩余"))).unwrap_or_default();
        let hours = d.power_on_hours.map(|h| format!("{} {}", tr!("通电时间"), tr!("{n} 小时", n = h))).unwrap_or_default();
        let written = d.written.map(|w| format!("{} {}", tr!("已写入"), crate::util::fmt_size(w))).unwrap_or_default();
        line(&tr!("硬盘"), join(vec![hw::drive_text(d), d.health_text.clone(), life, hours, written]));
        for x in &d.problems {
            line(&format!("{} !", tr!("硬盘")), x.clone());
        }
    }
    line(&tr!("系统"), tr!("{name} {version}（Build {build}，{arch}）", name = h.os.name, version = h.os.version, build = h.os.build, arch = h.os.arch));
    if !p.unread.is_empty() {
        line(&tr!("没读到"), p.unread.join(&tr!("、")));
    }

    r.push_str(&format!("\n== {} ==\n", tr!("异常记录")));
    let events = hw::event_lines(&h.os);
    if events.is_empty() {
        r.push_str(&format!("- {}\n", tr!("最近 30 天没有意外重启、蓝屏和硬件错误（WHEA）的记录。")));
    }
    for (k, v) in events {
        r.push_str(&format!("- {k}: {v}\n"));
    }
    for d in p.problems.iter().filter(|d| !d.harmless) {
        r.push_str(&format!("- {}: {} · {} {} ({})\n", tr!("没有正常工作的设备"), d.name, d.code, d.meaning, d.hardware_id));
    }

    let tips: Vec<_> = p.tips.iter().filter(|x| x.level == "warn").collect();
    if !tips.is_empty() {
        r.push_str(&format!("\n== {} ==\n", tr!("机灵的提醒")));
        for x in tips {
            r.push_str(&format!("- [{}] {}\n", x.area, x.title));
        }
    }

    r.push_str(&format!("\n== {} ==\n", tr!("实时读数")));
    match p.snap {
        None => r.push_str(&format!("- {}\n", tr!("这次没有读到实时读数。"))),
        Some(s) => {
            // the range of a few seconds says nothing
            let range = s.seconds >= 60;
            if range {
                r.push_str(&format!("- {}\n", tr!("方括号里是最近 {n} 分钟监测到的最低和最高值。", n = s.seconds / 60)));
            }
            for n in missing(s) {
                r.push_str(&format!("- ! {n}\n"));
            }
            let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
            for x in s.readings.iter().filter(|x| telling(x)) {
                let span = if range && x.min.is_finite() && x.max.is_finite() { format!(" [{:.0} … {:.0}]", x.min, x.max) } else { String::new() };
                let value = if x.value.is_finite() { format!("{:.0}", x.value) } else { "—".into() };
                // "0 MHz (空闲时关闭)": without the reason a graphics card at rest looks broken
                let why = if x.value == 0.0 && !x.note.is_empty() { format!(" ({})", x.note) } else { String::new() };
                let text = format!("{} {value} {}{why}{span}", x.label, x.unit);
                match groups.iter_mut().find(|g| g.0 == x.group) {
                    Some(g) => g.1.push(text),
                    None => groups.push((&x.group, vec![text])),
                }
            }
            for (g, v) in groups {
                r.push_str(&format!("- {g}: {}\n", v.join(dot)));
            }
        }
    }

    r.push_str(&format!("\n{}\n", tr!("{time} 由机灵 RigWise {version} 生成，已去掉电脑名、用户名和序列号。免费开源：{url}", time = chrono::Local::now().format("%Y-%m-%d %H:%M"), version = env!("CARGO_PKG_VERSION"), url = "https://github.com/kyzh99610/rigwise")));
    r
}

/// Cut out the profile path, the names, MAC addresses and account SIDs.
pub fn scrub(text: &str, p: &Private) -> String {
    let hidden = tr!("[已隐藏]");
    let mut t = text.to_string();
    if p.profile.chars().count() > 3 {
        t = replace_ci(&t, &p.profile, "%USERPROFILE%", true);
    }
    for n in &p.names {
        let ascii = n.is_ascii();
        if (ascii && n.len() < 3) || n.chars().count() < 2 || GENERIC.contains(&n.to_lowercase().as_str()) {
            continue;
        }
        // a Chinese name has no word boundary to look for
        t = replace_ci(&t, n, &hidden, ascii);
    }
    mask_sids(&mask_macs(&mask_instances(&t)))
}

/// Case-insensitive replace; `word`: only where the match doesn't continue a word on either side.
fn replace_ci(hay: &str, needle: &str, with: &str, word: bool) -> String {
    let n: Vec<char> = needle.chars().collect();
    let h: Vec<char> = hay.chars().collect();
    if n.is_empty() {
        return hay.to_string();
    }
    let wordch = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(hay.len());
    let mut i = 0;
    while i < h.len() {
        let end = i + n.len();
        let hit = end <= h.len()
            && h[i..end].iter().zip(&n).all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
            && (!word || ((i == 0 || !wordch(h[i - 1])) && (end == h.len() || !wordch(h[end]))));
        if hit {
            out.push_str(with);
            i = end;
        } else {
            out.push(h[i]);
            i += 1;
        }
    }
    out
}

/// Windows' names of single devices: PCI\VEN_1022&DEV_1502\4&2f0a&0&0041 → PCI\VEN_1022&DEV_1502\…
fn mask_instances(t: &str) -> String {
    const BUSES: &[&str] = &["PCI\\", "USB\\", "USBSTOR\\", "HID\\", "HDAUDIO\\", "SCSI\\", "ACPI\\", "DISPLAY\\", "SWD\\", "BTHENUM\\"];
    t.split_inclusive(char::is_whitespace)
        .map(|word| {
            // where an id begins: not inside a longer name or path, except the registry's …\Enum\USB\…
            let begins = |i: usize| {
                let before = &word[..i];
                let own = !before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '\\');
                let listed = i >= 5 && before.get(i - 5..).is_some_and(|x| x.eq_ignore_ascii_case("Enum\\"));
                (own || listed) && BUSES.iter().any(|b| word[i..].get(..b.len()).is_some_and(|x| x.eq_ignore_ascii_case(b)))
            };
            let Some((start, _)) = word.char_indices().find(|&(i, _)| begins(i)) else { return word.to_string() };
            let id = &word[start..];
            let kept = system::hardware_part(id);
            let Some(one) = id[kept.len()..].strip_prefix('\\') else { return word.to_string() };
            // what follows the id in the text stays: a bracket, a comma, Chinese text, the line's end
            let end = one.find(|c: char| !c.is_ascii_graphic() || "),;".contains(c)).unwrap_or(one.len());
            format!("{}{kept}\\…{}", &word[..start], mask_instances(&one[end..]))
        })
        .collect()
}

/// 00-1A-2B-3C-4D-5E / 00:1a:2b:3c:4d:5e → XX-XX-XX-XX-XX-XX (not inside a longer hex run).
fn mask_macs(t: &str) -> String {
    let c: Vec<char> = t.chars().collect();
    let hexish = |x: char| x.is_ascii_hexdigit() || x == ':' || x == '-';
    let mut out = String::with_capacity(t.len());
    let mut i = 0;
    while i < c.len() {
        let is_mac = i + 17 <= c.len()
            && (c[i + 2] == ':' || c[i + 2] == '-')
            && (0..17).all(|k| if k % 3 == 2 { c[i + k] == c[i + 2] } else { c[i + k].is_ascii_hexdigit() })
            && (i == 0 || !hexish(c[i - 1]))
            && (i + 17 == c.len() || !hexish(c[i + 17]));
        if is_mac {
            out.push_str("XX-XX-XX-XX-XX-XX");
            i += 17;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

/// S-1-5-21-<domain>-<rid> names one account: keep only its kind.
fn mask_sids(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(at) = rest.find("S-1-5-21-") {
        out.push_str(&rest[..at + 9]);
        let tail = &rest[at + 9..];
        let len = tail.find(|c: char| !(c.is_ascii_digit() || c == '-')).unwrap_or(tail.len());
        out.push('…');
        rest = &tail[len..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private() -> Private {
        Private { names: vec!["KAI-PC".into(), "kaiyuan".into(), "admin".into(), "小明".into()], profile: r"C:\Users\kaiyuan".into() }
    }

    #[test]
    fn scrub_cuts_names_paths_macs_and_sids() {
        // a made-up account SID, put together here so a search of the sources for real SIDs stays quiet
        let sid = format!("S-1-5-21-{}", "1111111111-2222222222-3333333333-1001");
        let text = format!(
            "电脑名 KAI-PC\nlog C:\\Users\\Kaiyuan\\AppData\\Local\\RigWise\nuser kaiyuan, kaiyuans\nadmin rights\n\
             MAC 00-1A-2B-3C-4D-5E and 00:1a:2b:3c:4d:5f\nGUID 8f87f311-c998-4d9e-a0c4-6065518c4f6d\ntask {sid} done\n小明的电脑"
        );
        let s = scrub(&text, &private());
        assert!(!s.to_lowercase().contains("kai-pc"), "{s}");
        assert!(s.contains(r"%USERPROFILE%\AppData\Local\RigWise"), "{s}");
        assert!(!s.contains("kaiyuan,"), "{s}");
        // a longer word that starts with the name is someone else's
        assert!(s.contains("kaiyuans"), "{s}");
        // generic names stay
        assert!(s.contains("admin rights"), "{s}");
        assert_eq!(s.matches("XX-XX-XX-XX-XX-XX").count(), 2, "{s}");
        assert!(s.contains("8f87f311-c998-4d9e-a0c4-6065518c4f6d"), "{s}");
        assert!(s.contains("S-1-5-21-… done"), "{s}");
        assert!(!s.contains("小明"), "{s}");
    }

    fn reading(key: &str, group: &str, label: &str, unit: &str, value: f64) -> sensors::Reading {
        sensors::Reading { key: key.into(), group: group.into(), label: label.into(), unit: unit.into(), value, min: value - 5.0, max: value + 20.0, avg: value, note: String::new(), throttle: None }
    }

    /// The text of the short report for `h`, read completely unless `unread` names something.
    fn forum_of(h: &hw::HwInfo, disks: &[disk::Disk], problems: &[system::ProblemDevice], unread: &[String], snap: Option<&sensors::Snapshot>) -> String {
        let settings = crate::settings::Settings::default();
        forum(&Parts { hw: h, disks, tips: &[], problems, unread, snap, ring0: "RAW REGISTERS", admin: true, settings: &settings, safety: None }, &private())
    }

    /// The page for a forum post: the parts, the drives, what went wrong and the readings that tell
    /// something, but no name, serial number or raw register.
    #[test]
    fn forum_report_is_short_and_private() {
        let mut h = hw::HwInfo::default();
        h.os.computer = "KAI-PC".into();
        h.os.name = "Windows 11 Pro".into();
        h.cpu.name = "Sample CPU".into();
        (h.cpu.cores, h.cpu.threads) = (8, 16);
        h.memory.total = 32 << 30;
        let stick = hw::Module { slot: "A2".into(), size: 16 << 30, kind: "DDR5".into(), speed: 6000, configured: 6000, part: "PART-1".into(), serial: "SERIAL-1".into(), ..Default::default() };
        h.memory.modules = vec![stick.clone(), hw::Module { slot: "B2".into(), serial: "SERIAL-2".into(), ..stick }];
        (h.os.unexpected, h.os.unexpected_bsod, h.os.unexpected_last) = (3, 0, "2026-12-01 10:00".into());
        (h.os.held_off, h.os.held_off_last) = (2, "2026-12-02 11:00".into());
        let drive = |model: &str, removable| disk::Disk { model: model.into(), serial: "SERIAL-3".into(), bus: "NVMe".into(), media: "SSD".into(), size_text: "1 TB".into(), health_text: "良好".into(), removable, problems: vec!["PROBLEM".into()], ..Default::default() };
        let snap = sensors::Snapshot {
            seconds: 600,
            fans_note: "WHY-NO-FANS".into(),
            readings: vec![
                reading("cpu_temp", "CPU", "TEMP", "°C", 45.0),
                reading("cpu_vid", "CPU", "VID", "V", 1.2),
                reading("cpu_pwr_cores", "CPU", "CORES", "W", 30.0),
                reading("gpu0_temp", "GPU", "GTEMP", "°C", 40.0),
                reading("gpu0_margin", "GPU", "MARGIN", "°C", 50.0),
                reading("disk0_ts1", "DISK", "EXTRA", "°C", 50.0),
                reading("sio_t_SYSTIN", "BOARD", "SYSTIN", "°C", 38.0),
                reading("sio_t_AUXTIN0", "BOARD", "AUXTIN0", "°C", 104.0),
                reading("fan_1", "BOARD", "FAN-ON", "RPM", 900.0),
                reading("fan_2", "BOARD", "FAN-STOPPED", "RPM", 0.0),
                reading("dimm_A2", "MEM", "STICK", "°C", f64::NAN),
            ],
            ..Default::default()
        };
        let r = forum_of(&h, &[drive("DRIVE", false), drive("USB-STICK", true)], &[], &[], Some(&snap));
        for want in ["Sample CPU · 8 核 16 线程", "2 × 16 GB DDR5", "PART-1", "DRIVE", "PROBLEM", "意外重启: 最近 30 天 3 次", "长按电源键关机: 最近 30 天 2 次", "CPU: TEMP 45 °C [40 … 65]\n", "GPU: GTEMP 40 °C", "BOARD: SYSTIN 38 °C [33 … 58] · FAN-ON 900 RPM [895 … 920] · FAN-STOPPED 0 RPM", "MEM: STICK — °C", "- ! 主板风扇转速：WHY-NO-FANS\n", "最近 10 分钟", "github.com/kyzh99610/rigwise"] {
            assert!(r.contains(want), "{want}: {r}");
        }
        for not in ["KAI-PC", "SERIAL", "USB-STICK", "RAW REGISTERS", "VID", "CORES", "MARGIN", "EXTRA", "AUXTIN", "没有意外重启"] {
            assert!(!r.contains(not), "{not}: {r}");
        }
        // plain lines are joined into one paragraph by forums that read Markdown
        let lines: Vec<&str> = r.lines().filter(|l| !l.is_empty() && !l.starts_with("==")).collect();
        assert!(lines[1..lines.len() - 1].iter().all(|l| l.starts_with("- ")), "{r}");
    }

    /// What the 8700G gave on 2026-12-28 with an RX 9070 XT, low-level reading suspended after a crash.
    #[test]
    fn forum_report_of_an_amd_pc() {
        let (igpu, card) = ("显卡 · AMD Radeon 780M Graphics", "显卡 · AMD Radeon RX 9070 XT");
        let mut readings: Vec<sensors::Reading> = [
            ("cpu_pwr", "处理器", "CPU 封装功耗", "W", 42.78),
            ("cpu_total", "处理器", "总占用", "%", 9.39),
            ("cpu_util", "处理器", "总占用（任务管理器口径）", "%", 10.78),
            ("eff_avg", "处理器", "有效频率（平均）", "MHz", 452.85),
            ("cpu_kernel", "处理器", "内核态（系统和驱动）", "%", 3.98),
            ("amd0_temp", igpu, "核心温度", "°C", 43.0),
            ("amd0_util", igpu, "占用", "%", 0.0),
            ("amd0_clk", igpu, "核心频率", "MHz", 800.0),
            ("amd0_mclk", igpu, "内存频率", "MHz", 3000.0),
            ("amd1_temp", card, "核心温度", "°C", 39.0),
            ("amd1_hot", card, "热点温度", "°C", 44.0),
            ("amd1_mtemp", card, "显存温度", "°C", 62.0),
            ("amd1_util", card, "占用", "%", 0.0),
            ("amd1_clk", card, "核心频率", "MHz", 0.0),
            ("amd1_mclk", card, "显存频率", "MHz", 24.0),
            ("amd1_tbp", card, "整卡功耗", "W", 5.0),
            ("amd1_fan", card, "风扇", "rpm", 0.0),
            ("amd1_volt", card, "核心电压", "mV", f64::NAN),
            ("npu_AMD NPU Compute Accelerator Device", "NPU · AMD NPU Compute Accelerator Device", "占用", "%", 0.0),
            ("disk0_temp", "硬盘 · ESR01TBTLG-E6GBTNB4（C:）", "温度", "°C", 46.0),
            ("disk0_act", "硬盘 · ESR01TBTLG-E6GBTNB4（C:）", "忙碌时间", "%", 2.76),
        ]
        .into_iter()
        .map(|(k, g, l, u, v)| reading(k, g, l, u, v))
        .collect();
        for x in &mut readings {
            x.note = match x.key.as_str() {
                "amd1_clk" => "空闲时关闭",
                "amd1_fan" => "低温停转",
                "amd1_mtemp" => "显存颗粒里最热的一颗",
                _ => "",
            }
            .into();
        }
        let snap = sensors::Snapshot { seconds: 5, ring0: "上次使用时电脑没有正常关机，这次先关闭了底层读取。".into(), readings, ..Default::default() };
        let r = forum_of(&hw::HwInfo::default(), &[], &[], &[], Some(&snap));
        let live: Vec<&str> = r.lines().skip_while(|l| !l.contains("实时读数")).skip(1).take_while(|l| !l.is_empty()).collect();
        assert_eq!(
            live,
            [
                "- ! CPU 温度、风扇转速、内存温度：上次使用时电脑没有正常关机，这次先关闭了底层读取。",
                "- 处理器: CPU 封装功耗 43 W · 总占用（任务管理器口径） 11 %",
                "- 显卡 · AMD Radeon 780M Graphics: 核心温度 43 °C · 占用 0 % · 核心频率 800 MHz",
                "- 显卡 · AMD Radeon RX 9070 XT: 核心温度 39 °C · 热点温度 44 °C · 显存温度 62 °C · 占用 0 % · 核心频率 0 MHz (空闲时关闭) · 整卡功耗 5 W · 风扇 0 rpm (低温停转)",
                "- 硬盘 · ESR01TBTLG-E6GBTNB4（C:）: 温度 46 °C",
            ]
        );
    }

    /// The 8700G's NPU stood in the reports with the part that names the device in that one PC.
    #[test]
    fn device_instances_are_cut() {
        let (npu, usb) = (r"PCI\VEN_1022&DEV_1502&SUBSYS_15021022&REV_00", r"USB\VID_046D&PID_C52B");
        assert_eq!(mask_instances(&format!("  硬件 ID     {npu}\\4&2F0A1B2C&0&0041\n  next")), format!("  硬件 ID     {npu}\\…\n  next"));
        assert_eq!(mask_instances(&format!("name: 43 ({usb}\\SN12345678), more")), format!("name: 43 ({usb}\\…), more"));
        assert_eq!(mask_instances(&format!("设备{usb}\\SN1，{npu}\\4&2F，好")), format!("设备{usb}\\…，{npu}\\…，好"));
        assert_eq!(mask_instances(&format!(r"HKLM\SYSTEM\CurrentControlSet\Enum\{usb}\SN1")), format!(r"HKLM\SYSTEM\CurrentControlSet\Enum\{usb}\…"));
        // without an instance, and paths that only look alike, nothing changes
        for t in [npu, usb, r"C:\Windows\System32\drivers", r"D:\Drivers\USB\Intel\setup.exe", r"HKLM\SOFTWARE\Vendor\Key", "PCIe 4.0 x16"] {
            assert_eq!(mask_instances(t), t);
        }
        assert_eq!(system::hardware_part(&format!("{npu}\\4&2F0A1B2C&0&0041")), npu);
    }

    /// "Nothing went wrong" only when everything was read; a list that wasn't is named.
    #[test]
    fn forum_report_names_what_was_not_read() {
        let none = "最近 30 天没有意外重启、蓝屏和硬件错误（WHEA）的记录。";
        let mut h = hw::HwInfo::default();
        let r = forum_of(&h, &[], &[], &[], None);
        assert!(r.contains(none) && !r.contains("没读到") && r.contains("这次没有读到实时读数。"), "{r}");
        h.os.hw_errors.error = "WHY".into();
        let r = forum_of(&h, &[], &[], &["硬盘列表".into()], None);
        assert!(!r.contains(none) && r.contains("硬件错误: 这次没读到：WHY") && r.contains("- 没读到: 硬盘列表"), "{r}");
        h.os.hw_errors.error.clear();
        h.os.unread = vec!["意外重启记录".into()];
        let r = forum_of(&h, &[], &[], &[], None);
        assert!(!r.contains(none) && r.contains("- 没读到: 意外重启记录"), "{r}");
        // without the low-level driver one line says what is missing for it
        let snap = sensors::Snapshot { ring0: "NO-DRIVER".into(), fans_note: "FANS".into(), readings: vec![reading("cpu_pwr", "CPU", "POWER", "W", 45.0)], ..Default::default() };
        let r = forum_of(&hw::HwInfo::default(), &[], &[], &[], Some(&snap));
        assert!(r.contains("- ! CPU 温度、风扇转速、内存温度：NO-DRIVER\n") && !r.contains("FANS"), "{r}");
        // a few seconds of measuring have no range worth a line
        let snap = sensors::Snapshot { seconds: 4, readings: vec![reading("cpu_temp", "CPU", "TEMP", "°C", 45.0)], ..Default::default() };
        let r = forum_of(&hw::HwInfo::default(), &[], &[], &[], Some(&snap));
        assert!(r.contains("CPU: TEMP 45 °C\n") && !r.contains("方括号"), "{r}");
    }

    #[test]
    fn mac_pattern_needs_its_own_boundaries() {
        // part of a longer hex dump or a 7-pair run is no MAC address
        assert_eq!(mask_macs("00-1A-2B-3C-4D-5E-6F"), "00-1A-2B-3C-4D-5E-6F");
        assert_eq!(mask_macs("A00:1a:2b:3c:4d:5e"), "A00:1a:2b:3c:4d:5e");
        assert_eq!(mask_macs("00-1A:2B-3C-4D-5E"), "00-1A:2B-3C-4D-5E");
        assert_eq!(mask_macs("x 00-1A-2B-3C-4D-5E."), "x XX-XX-XX-XX-XX-XX.");
    }

    #[test]
    fn numbers_drop_trailing_zeros() {
        assert_eq!(num(1.5), "1.5");
        assert_eq!(num(36.0), "36");
        assert_eq!(num(1.23456), "1.235");
        assert_eq!(num(-0.0001), "0");
        assert_eq!(num(f64::NAN), "—");
    }
}
