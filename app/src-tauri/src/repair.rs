//! Built-in Windows repair tools with live progress: DISM (component store) and SFC (system files).

use serde::Serialize;
use std::process::Command;
use std::time::{Duration, Instant};

use crate::progress::Reporter;
use crate::system;
use crate::util::{self, log, percent_in};
use crate::wuerr::{self, ErrInfo};

#[derive(Serialize, Clone, Debug)]
pub struct RepairResult {
    pub tool: String,
    pub ok: bool,
    pub reboot: bool,
    /// none = nothing wrong, fixed = problems repaired, repairable, unfixable, failed
    pub found: String,
    pub message: String,
    pub detail: String,
    pub code: String,
    pub explain: Option<ErrInfo>,
    pub minutes: u64,
}

fn mins(start: Instant) -> u64 {
    start.elapsed().as_secs() / 60
}

fn elapsed_text(start: Instant) -> String {
    let s = start.elapsed().as_secs();
    if s < 60 { format!("已用 {s} 秒") } else { format!("已用 {} 分 {} 秒", s / 60, s % 60) }
}

/// Last few meaningful lines, for the "details" box.
fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('[') && percent_in(l).is_none())
        .collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn error_code_in(text: &str) -> Option<u32> {
    let i = text.find("Error: 0x").or_else(|| text.find("错误: 0x"))?;
    let hex: String = text[i..].split("0x").nth(1)?.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    u32::from_str_radix(&hex, 16).ok()
}

/// kind: "restore" (RestoreHealth), "check" (CheckHealth, seconds), "scan" (ScanHealth), "cleanup" (StartComponentCleanup)
pub fn dism(kind: &str, rep: &Reporter) -> RepairResult {
    let (arg, item, label, hint, timeout_min) = match kind {
        "check" => ("/CheckHealth", "dism_check", "快速检查组件存储", "", 10),
        "scan" => ("/ScanHealth", "dism_scan", "扫描组件存储", "通常 3–10 分钟", 90),
        "cleanup" => ("/StartComponentCleanup", "dism_cleanup", "清理组件存储", "通常 5–15 分钟", 120),
        _ => ("/RestoreHealth", "dism_restore", "修复系统映像（组件存储）", "通常 5–20 分钟；在 62% 或 84% 停很久是正常的，别关", 180),
    };
    let start = Instant::now();
    rep.send(item, "run", &format!("正在{label}…{}", if hint.is_empty() { String::new() } else { format!("（{hint}）") }));
    let mut cmd = Command::new(format!("{}\\System32\\Dism.exe", util::windir()));
    cmd.args(["/Online", "/Cleanup-Image", arg, "/English"]);
    let mut last = -1.0f64;
    let rep2 = rep.clone();
    let out = util::run_stream(cmd, Duration::from_secs(timeout_min * 60), |line| {
        if let Some(p) = percent_in(line) {
            if (p - last).abs() >= 0.1 {
                last = p;
                let h = if hint.is_empty() { String::new() } else { format!("，{hint}") };
                rep2.percent(item, "run", &format!("正在{label} {p:.1}%（{}{h}）", elapsed_text(start)), p);
            }
        }
    });
    let mut r = RepairResult {
        tool: item.into(),
        ok: false,
        reboot: false,
        found: "failed".into(),
        message: String::new(),
        detail: String::new(),
        code: String::new(),
        explain: None,
        minutes: mins(start),
    };
    match out {
        Err(e) => r.message = e,
        Ok(o) if o.timed_out => r.message = format!("{label}超过 {timeout_min} 分钟没完成，已停止"),
        Ok(o) => {
            let text = format!("{}\n{}", o.stdout, o.stderr);
            r.detail = tail(&text, 8);
            let code = o.code_u32().unwrap_or(1);
            let low = text.to_lowercase();
            if code == 0 || code == 3010 {
                r.ok = true;
                r.reboot = code == 3010;
                r.found = if low.contains("corruption was repaired") {
                    "fixed"
                } else if low.contains("component store is repairable") {
                    "repairable"
                } else if low.contains("cannot be repaired") {
                    "unfixable"
                } else {
                    "none"
                }
                .into();
                r.message = match (kind, r.found.as_str()) {
                    ("check" | "scan", "none") => "组件存储完好，没有发现损坏".into(),
                    ("check" | "scan", "repairable") => "发现组件存储有损坏，可以修复（点“修复系统映像”）".into(),
                    (_, "unfixable") => "组件存储损坏且无法自动修复，建议用“重装当前 Windows（保留文件和应用）”".into(),
                    ("restore", "fixed") => "发现损坏并已修复好".into(),
                    ("restore", _) => "修复完成，系统映像完好".into(),
                    ("cleanup", _) => "组件存储清理完成".into(),
                    _ => "完成".into(),
                };
                if r.found == "repairable" || r.found == "unfixable" {
                    r.ok = kind != "restore";
                }
            } else {
                let c = error_code_in(&text).unwrap_or(code);
                let e = wuerr::explain(c);
                r.code = e.code.clone();
                r.message = if c == 0x800F081F {
                    "修复失败：找不到修复需要的源文件（0x800F081F）。通常是 Windows 更新本身也坏了，可以先“重置更新组件”再试，或者用“重装当前 Windows（保留文件和应用）”".into()
                } else if c == 0x80070005 || low.contains("elevated permissions") {
                    "需要管理员权限".into()
                } else {
                    format!("失败（{}）：{}", e.code, e.meaning)
                };
                r.explain = Some(e);
            }
        }
    }
    r.minutes = mins(start);
    if r.reboot {
        system::mark_reboot_needed("DISM 修复");
    }
    log(&format!("DISM {kind}: ok={} found={} {}", r.ok, r.found, r.message));
    rep.send(item, if r.ok { "done" } else { "error" }, &r.message);
    r
}

pub fn sfc(rep: &Reporter) -> RepairResult {
    let item = "sfc";
    let start = Instant::now();
    // where CBS.log stands now, so only this run's lines are read afterwards
    let cbs_mark = (cbs_log_path(), std::fs::metadata(cbs_log_path()).map(|m| m.len()).unwrap_or(0), chrono::Local::now().naive_local());
    rep.send(item, "run", "正在检查系统文件（通常 5–15 分钟）…");
    let cmd = {
        let mut c = Command::new(format!("{}\\System32\\sfc.exe", util::windir()));
        c.arg("/scannow");
        c
    };
    let mut last = -1.0f64;
    let rep2 = rep.clone();
    let out = util::run_stream(cmd, Duration::from_secs(120 * 60), |line| {
        if let Some(p) = percent_in(line) {
            if (p - last).abs() >= 1.0 {
                last = p;
                rep2.percent(item, "run", &format!("正在检查系统文件 {p:.0}%（{}，通常 5–15 分钟）", elapsed_text(start)), p);
            }
        }
    });
    let mut r = RepairResult {
        tool: item.into(),
        ok: false,
        reboot: false,
        found: "failed".into(),
        message: String::new(),
        detail: String::new(),
        code: String::new(),
        explain: None,
        minutes: 0,
    };
    match out {
        Err(e) => r.message = e,
        Ok(o) if o.timed_out => r.message = "系统文件检查超过 2 小时没完成，已停止".into(),
        Ok(o) => {
            let text = format!("{}\n{}", o.stdout, o.stderr);
            r.detail = tail(&text, 6);
            // sfc has no /English switch: if its words are not understood (another display
            // language), CBS.log - always English - says what happened
            let verdict = sfc_verdict(&text).or_else(|| {
                let (path, offset, since) = &cbs_mark;
                let lines = cbs_lines_since(&read_cbs_from(path, *offset), *since);
                let v = cbs_verdict(&lines);
                log(&format!("SFC 输出没读懂，改看 CBS.log（{} 行本次记录）：{}", lines.len(), v.map(|x| x.1).unwrap_or("还是不确定")));
                if v.is_some() {
                    r.detail = format!("{}\n（结果根据 CBS.log 判断）", r.detail).trim().to_string();
                }
                v
            });
            let (ok, found, msg, reboot) = verdict.unwrap_or(SFC_UNKNOWN);
            r.ok = ok;
            r.found = found.into();
            r.message = msg.into();
            r.reboot = reboot;
        }
    }
    r.minutes = mins(start);
    if r.reboot {
        system::mark_reboot_needed("系统文件修复");
    }
    log(&format!("SFC: ok={} found={} {}", r.ok, r.found, r.message));
    rep.send(item, if r.ok { "done" } else { "error" }, &r.message);
    r
}

/// (ok, found, message, reboot)
type Verdict = (bool, &'static str, &'static str, bool);

const SFC_UNKNOWN: Verdict = (false, "failed", "系统文件检查结束，但没读懂结果，详情见下方", false);
const SFC_NONE: Verdict = (true, "none", "系统文件完好，没有发现问题", false);
const SFC_FIXED: Verdict = (true, "fixed", "发现损坏的系统文件，已经全部修复。建议重启一次电脑", true);
const SFC_UNFIXABLE: Verdict = (false, "unfixable", "发现损坏的系统文件，部分没能修复。建议先“修复系统映像（DISM）”，再检查一次系统文件", false);

/// The verdict from sfc's output (English or Chinese Windows); None = not understood.
fn sfc_verdict(text: &str) -> Option<Verdict> {
    let t = text.to_lowercase();
    let any = |keys: &[&str]| keys.iter().any(|k| t.contains(k));
    Some(if any(&["repair pending", "修复挂起"]) {
        (false, "failed", "有一个之前的系统修复还没完成，需要先重启电脑，然后再检查一次", true)
    } else if any(&["did not find any integrity violations", "未找到任何完整性冲突"]) {
        SFC_NONE
    } else if any(&["unable to fix", "无法修复"]) {
        SFC_UNFIXABLE
    } else if any(&["successfully repaired", "成功修复"]) {
        SFC_FIXED
    } else if any(&["could not start the repair service", "无法启动修复服务"]) {
        (false, "failed", "启动不了修复服务（Windows 模块安装程序可能被禁用了）。可以在 Windows 更新页“恢复被禁用的服务”", false)
    } else if any(&["could not perform the requested operation", "无法执行请求的操作"]) {
        (false, "failed", "系统文件检查没法运行。先重启电脑再试；还不行先运行“修复系统映像（DISM）”", false)
    } else if any(&["administrator", "管理员"]) {
        (false, "failed", "需要管理员权限", false)
    } else {
        return None;
    })
}

// ------------------------------------------------------------------ CBS.log fallback

fn cbs_log_path() -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}\\Logs\\CBS\\CBS.log", util::windir()))
}

/// CBS.log from byte `offset` on (where it stood before sfc started). If the log was rolled over
/// meanwhile (now shorter than `offset`), the whole new file. At most the last 64 MB.
fn read_cbs_from(path: &std::path::Path, offset: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    const MAX: u64 = 64 << 20;
    let Ok(mut f) = std::fs::File::open(path) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut from = if offset <= len { offset } else { 0 };
    if len - from > MAX {
        from = len - MAX;
    }
    if f.seek(SeekFrom::Start(from)).is_err() {
        return String::new();
    }
    let mut b = Vec::new();
    let _ = f.take(MAX).read_to_end(&mut b);
    String::from_utf8_lossy(&b).to_string()
}

/// The lines of `text` written at or after `since` (CBS.log lines start with local
/// "YYYY-MM-DD HH:MM:SS,"; lines without a time belong to the line before them).
fn cbs_lines_since(text: &str, since: chrono::NaiveDateTime) -> Vec<String> {
    let since = since - chrono::Duration::seconds(2);
    let mut keep = false;
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(ts) = line.get(..19).and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S").ok()) {
            keep = ts >= since;
        }
        if keep {
            out.push(line.to_string());
        }
    }
    out
}

/// The first "quoted" name in a line, lower case.
fn quoted(line: &str) -> Option<String> {
    let mut parts = line.split('"');
    parts.next()?;
    parts.next().filter(|s| !s.is_empty()).map(|s| s.to_lowercase())
}

/// The verdict from this run's [SR] lines in CBS.log; None = they do not say.
fn cbs_verdict(lines: &[String]) -> Option<Verdict> {
    let sr: Vec<String> = lines.iter().filter(|l| l.contains("[SR]")).map(|l| l.to_lowercase()).collect();
    if sr.is_empty() {
        return None;
    }
    let verified = sr.iter().any(|l| l.contains("verify complete"));
    // files found corrupt that could not be fixed in place
    let broken: Vec<String> = sr.iter().filter(|l| l.contains("cannot repair member file")).filter_map(|l| quoted(l)).collect();
    let repairs: Vec<&String> = sr.iter().filter(|l| l.contains("repairing corrupted file") || l.contains("repaired file")).collect();
    if sr.iter().any(|l| l.contains("could not reproject corrupted file")) {
        return Some(SFC_UNFIXABLE);
    }
    if !broken.is_empty() {
        // fixed only if every broken file was later repaired from the component store
        let all_repaired = broken.iter().all(|b| {
            let q = format!("\"{b}\"");
            repairs.iter().any(|r| r.contains(&q))
        });
        return Some(if all_repaired { SFC_FIXED } else { SFC_UNFIXABLE });
    }
    if !repairs.is_empty() {
        return Some(SFC_FIXED);
    }
    if verified {
        return Some(SFC_NONE);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sfc_results() {
        let v = |t: &str| sfc_verdict(t).unwrap();
        assert_eq!(v("Windows Resource Protection did not find any integrity violations.").1, "none");
        assert_eq!(v("Windows 资源保护未找到任何完整性冲突。").1, "none");
        assert_eq!(v("Windows Resource Protection found corrupt files and successfully repaired them.").1, "fixed");
        assert_eq!(v("Windows 资源保护找到了损坏文件并成功修复了它们。").1, "fixed");
        assert_eq!(v("Windows Resource Protection found corrupt files but was unable to fix some of them.").1, "unfixable");
        assert_eq!(v("Windows 资源保护找到了损坏文件，但无法修复其中某些文件。").1, "unfixable");
        assert!(v("There is a system repair pending which requires reboot to complete.").3);
        // German: not understood -> CBS.log decides
        assert!(sfc_verdict("Der Windows-Ressourcenschutz hat keine Integritätsverletzungen gefunden.").is_none());
    }

    fn t(s: &str) -> chrono::NaiveDateTime {
        chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn cbs_only_this_run() {
        let log = "2026-12-12 09:00:00, Info                  CSI    00000001 [SR] Cannot repair member file [l:7]\"old.dll\" of X\n\
                   2026-12-12 10:00:01, Info                  CSI    00000002 [SR] Verifying 100 components\n\
                   2026-12-12 10:00:05, Info                  CSI    00000003 [SR] Verify complete\n\
                   continuation line without a time\n";
        let lines = cbs_lines_since(log, t("2026-12-12 10:00:00"));
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| !l.contains("old.dll")));
        assert_eq!(cbs_verdict(&lines).unwrap().1, "none");
    }

    #[test]
    fn cbs_verdicts() {
        let v = |s: &str| cbs_verdict(&s.lines().map(String::from).collect::<Vec<_>>()).map(|x| x.1);
        assert_eq!(v("2026-12-12 10:00:05, Info CSI 0000000a [SR] Verify complete"), Some("none"));
        assert_eq!(
            v("2026-12-12 10:00:05, Info CSI 0000000a [SR] Cannot repair member file [l:9]\"Foo.dll\" of Microsoft-Windows-Foo, hashes do not match\n\
               2026-12-12 10:00:06, Info CSI 0000000b [SR] Repairing corrupted file \\??\\C:\\WINDOWS\\System32\\[l:9]\"foo.dll\" from store\n\
               2026-12-12 10:00:07, Info CSI 0000000c [SR] Verify complete"),
            Some("fixed")
        );
        assert_eq!(
            v("2026-12-12 10:00:05, Info CSI 0000000a [SR] Cannot repair member file [l:9]\"Foo.dll\" of Microsoft-Windows-Foo\n\
               2026-12-12 10:00:05, Info CSI 0000000b [SR] Cannot repair member file [l:9]\"Bar.dll\" of Microsoft-Windows-Bar\n\
               2026-12-12 10:00:06, Info CSI 0000000c [SR] Repairing corrupted file \\??\\C:\\WINDOWS\\System32\\[l:9]\"foo.dll\" from store\n\
               2026-12-12 10:00:07, Info CSI 0000000d [SR] Verify complete"),
            Some("unfixable")
        );
        assert_eq!(v("2026-12-12 10:00:06, Info CSI 0000000c [SR] Repaired file \\SystemRoot\\WinSxS\\x\\[ml:9]\"bar.dll\" by copying from backup"), Some("fixed"));
        assert_eq!(v("2026-12-12 10:00:06, Info CSI 0000000c [SR] Verifying 100 components"), None);
        assert_eq!(v("2026-12-12 10:00:06, Info CBS Session: 1234 initialized"), None);
    }
    #[test]
    fn dism_error_code() {
        assert_eq!(error_code_in("Error: 0x800f081f\n\nThe source files could not be found."), Some(0x800F081F));
        assert_eq!(error_code_in("all good"), None);
    }
}
