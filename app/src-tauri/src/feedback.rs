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
    pub snap: Option<&'a sensors::Snapshot>,
    /// `ring0::diagnostics()`: raw MSR, SPD (serials masked), memory controller, SMU and Super I/O
    /// registers, or why they couldn't be read
    pub ring0: &'a str,
    pub admin: bool,
    pub settings: &'a crate::settings::Settings,
    pub safety: &'a crate::defender::Status,
}

/// The report, already scrubbed.
pub fn report(p: &Parts, private: &Private) -> String {
    scrub(&build(p), private)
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

    if !p.problems.is_empty() {
        r.push_str(&format!("\n== {} ==\n", tr!("没有正常工作的设备")));
        for d in p.problems {
            r.push_str(&format!("  {}: {} {} ({})\n", d.name, d.code, d.meaning, d.hardware_id));
        }
    }

    r.push_str(&format!("\n== {} ==\n{}", tr!("安全体检"), crate::defender::report_lines(p.safety)));

    r.push_str(&format!("\n== {} ==\n", tr!("实时读数")));
    match p.snap {
        None => r.push_str(&format!("  {}\n", tr!("实时监测没有在运行，这一节没有读数（打开“实时监控”页或设置里的“在后台持续监测”后再导出）。"))),
        Some(s) => {
            for n in [&s.ring0, &s.fans_note, &s.smu_note] {
                if !n.is_empty() {
                    r.push_str(&format!("  ! {n}\n"));
                }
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
    mask_sids(&mask_macs(&t))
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
