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
    /// how long it ran
    pub seconds: u64,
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
    let i = text.find("Error: 0x").or_else(|| text.find("错误: 0x"))?; // i18n-ignore (tool output)
    let hex: String = text[i..].split("0x").nth(1)?.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    u32::from_str_radix(&hex, 16).ok()
}

/// kind: "restore" (RestoreHealth), "check" (CheckHealth, seconds), "scan" (ScanHealth), "cleanup" (StartComponentCleanup)
pub fn dism(kind: &str, rep: &Reporter) -> RepairResult {
    let (arg, item, timeout_min) = match kind {
        "check" => ("/CheckHealth", "dism_check", 10),
        "scan" => ("/ScanHealth", "dism_scan", 90),
        "cleanup" => ("/StartComponentCleanup", "dism_cleanup", 120),
        _ => ("/RestoreHealth", "dism_restore", 180),
    };
    // a whole ScanHealth took 1 min 34 s on the 13900KS (2026-12-21), RestoreHealth 15 min (2026-12-16)
    // whole sentences per kind, so each translates on its own; no elapsed time in them: the window's
    // job card counts it every second, and a second one here, which only moves with the percentage,
    // showed another number beside it
    let progress_text = |p: f64| match kind {
        "check" => tr!("正在快速检查组件存储 {p:.1}%", p),
        "scan" => tr!("正在扫描组件存储 {p:.1}%（通常 1–10 分钟）", p),
        "cleanup" => tr!("正在清理组件存储 {p:.1}%（通常 5–15 分钟）", p),
        _ => tr!("正在修复系统映像（组件存储） {p:.1}%（通常 5–20 分钟；在 62% 或 84% 停很久是正常的，别关）", p),
    };
    let start = Instant::now();
    let start_text = match kind {
        "check" => tr!("正在快速检查组件存储…"),
        "scan" => tr!("正在扫描组件存储…（通常 1–10 分钟）"),
        "cleanup" => tr!("正在清理组件存储…（通常 5–15 分钟）"),
        _ => tr!("正在修复系统映像（组件存储）…（通常 5–20 分钟；在 62% 或 84% 停很久是正常的，别关）"),
    };
    rep.send(item, "run", &start_text);
    let mut cmd = Command::new(format!("{}\\System32\\Dism.exe", util::windir()));
    cmd.args(["/Online", "/Cleanup-Image", arg, "/English"]);
    let mut last = -1.0f64;
    let out = util::run_stream(cmd, Duration::from_secs(timeout_min * 60), |line| {
        if let Some(p) = percent_in(line) {
            if (p - last).abs() >= 0.1 {
                last = p;
                rep.percent(item, "run", &progress_text(p), p);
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
        seconds: start.elapsed().as_secs(),
    };
    match out {
        Err(e) => r.message = e,
        Ok(o) if o.timed_out => {
            let n = timeout_min;
            r.message = match kind {
                "check" => tr!("快速检查组件存储超过 {n} 分钟没完成，已停止", n),
                "scan" => tr!("扫描组件存储超过 {n} 分钟没完成，已停止", n),
                "cleanup" => tr!("清理组件存储超过 {n} 分钟没完成，已停止", n),
                _ => tr!("修复系统映像（组件存储）超过 {n} 分钟没完成，已停止", n),
            }
        }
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
                    // CheckHealth only reads a mark that an earlier scan or a failed update left: it called
                    // the 9800X3D + 4080 SUPER's store whole where ScanHealth found 2 damaged files (2026-12-23)
                    ("check", "none") => tr!("组件存储没有损坏标记。这是几秒钟的快速检查，只看标记，不逐个检查文件；要查彻底，用“全面扫描组件存储”"),
                    ("scan", "none") => tr!("组件存储完好，没有发现损坏"),
                    ("check" | "scan", "repairable") => tr!("发现组件存储有损坏，可以修复（点“修复系统映像（DISM）”）"),
                    (_, "unfixable") => tr!("组件存储损坏且无法自动修复，建议用“重装当前 Windows（保留文件和应用）”"),
                    ("restore", "fixed") => tr!("发现损坏并已修复好"),
                    ("restore", _) => tr!("修复完成，系统映像完好"),
                    ("cleanup", _) => tr!("组件存储清理完成"),
                    _ => tr!("完成"),
                };
                if r.found == "repairable" || r.found == "unfixable" {
                    r.ok = kind != "restore";
                }
            } else {
                let c = error_code_in(&text).unwrap_or(code);
                let e = wuerr::explain(c);
                r.code = e.code.clone();
                r.message = if c == 0x800F081F {
                    tr!("修复失败：找不到修复需要的源文件（0x800F081F）。通常是 Windows 更新本身也坏了，可以先“重置更新组件”再试，或者用“重装当前 Windows（保留文件和应用）”")
                } else if c == 0x80070005 || low.contains("elevated permissions") {
                    tr!("需要管理员权限")
                } else {
                    tr!("失败（{code}）：{meaning}", code = e.code, meaning = e.meaning)
                };
                r.explain = Some(e);
            }
        }
    }
    r.seconds = start.elapsed().as_secs();
    if r.reboot {
        system::mark_reboot_needed(&tr!("DISM 修复"));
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
    // a whole run took 1 min 54 s on the 13900KS (2026-12-16)
    rep.send(item, "run", &tr!("正在检查系统文件（通常 1–15 分钟）…"));
    let cmd = {
        let mut c = Command::new(format!("{}\\System32\\sfc.exe", util::windir()));
        c.arg("/scannow");
        c
    };
    let mut last = -1.0f64;
    let mut reached: Option<f64> = None;
    let out = util::run_stream(cmd, Duration::from_secs(120 * 60), |line| {
        if let Some(p) = percent_in(line) {
            reached = Some(p);
            if (p - last).abs() >= 1.0 {
                last = p;
                rep.percent(item, "run", &tr!("正在检查系统文件 {p:.0}%（通常 1–15 分钟）", p), p);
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
        seconds: 0,
    };
    match out {
        Err(e) => r.message = e,
        Ok(o) if o.timed_out => r.message = tr!("系统文件检查超过 2 小时没完成，已停止"),
        Ok(o) => {
            let text = format!("{}\n{}", o.stdout, o.stderr);
            r.detail = tail(&text, 6);
            // sfc has no /English switch: if its words are not understood (another display
            // language), CBS.log - always English - says what happened
            let verdict = sfc_verdict(&text).or_else(|| {
                let (path, offset, since) = &cbs_mark;
                let lines = cbs_lines_since(&read_cbs_from(path, *offset), *since);
                let v = cbs_verdict(&lines, reached.is_none_or(|p| p >= 100.0));
                let what = v.map(|x| x.1.to_string()).unwrap_or_else(|| tr!("还是不确定"));
                log(&tr!("SFC 输出没读懂，改看 CBS.log（{n} 行本次记录）：{what}", n = lines.len(), what));
                if v.is_some() {
                    r.detail = format!("{}\n{}", r.detail, tr!("（结果根据 CBS.log 判断）")).trim().to_string();
                }
                v
            });
            let (ok, found, msg, reboot) = verdict.unwrap_or(SFC_UNKNOWN);
            r.ok = ok;
            r.found = found.into();
            r.message = crate::i18n::t(msg);
            r.reboot = reboot;
        }
    }
    r.seconds = start.elapsed().as_secs();
    if r.reboot {
        system::mark_reboot_needed(&tr!("系统文件修复"));
    }
    log(&format!("SFC: ok={} found={} {}", r.ok, r.found, r.message));
    rep.send(item, if r.ok { "done" } else { "error" }, &r.message);
    r
}

/// (ok, found, message, reboot); the message is marked with `tk!` and translated where it is used
type Verdict = (bool, &'static str, &'static str, bool);

const SFC_UNKNOWN: Verdict = (false, "failed", tk!("系统文件检查结束，但没读懂结果，详情见下方"), false);
const SFC_NONE: Verdict = (true, "none", tk!("系统文件完好，没有发现问题"), false);
const SFC_FIXED: Verdict = (true, "fixed", tk!("发现损坏的系统文件，已经全部修复。建议重启一次电脑"), true);
const SFC_UNFIXABLE: Verdict = (false, "unfixable", tk!("发现损坏的系统文件，部分没能修复。建议先“修复系统映像（DISM）”，再检查一次系统文件"), false);

/// The verdict from sfc's output (English or Chinese Windows); None = not understood.
fn sfc_verdict(text: &str) -> Option<Verdict> {
    let t = text.to_lowercase();
    let any = |keys: &[&str]| keys.iter().any(|k| t.contains(k));
    // the Chinese patterns match sfc's own output on Chinese Windows
    Some(if any(&["repair pending", "修复挂起"]) { // i18n-ignore
        (false, "failed", tk!("有一个之前的系统修复还没完成，需要先重启电脑，然后再检查一次"), true)
    } else if any(&["did not find any integrity violations", "未找到任何完整性冲突"]) { // i18n-ignore
        SFC_NONE
    } else if any(&["unable to fix", "无法修复"]) { // i18n-ignore
        SFC_UNFIXABLE
    } else if any(&["successfully repaired", "成功修复"]) { // i18n-ignore
        SFC_FIXED
    } else if any(&["could not start the repair service", "无法启动修复服务"]) { // i18n-ignore
        (false, "failed", tk!("启动不了修复服务（Windows 模块安装程序可能被禁用了）。可以在 Windows 更新页“恢复被禁用的服务”"), false)
    } else if any(&["could not perform the requested operation", "无法执行请求的操作"]) { // i18n-ignore
        (false, "failed", tk!("系统文件检查没法运行。先重启电脑再试；还不行先运行“修复系统映像（DISM）”"), false)
    } else if any(&["administrator", "管理员"]) { // i18n-ignore
        (false, "failed", tk!("需要管理员权限"), false)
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

/// The verdict from this run's [SR] lines in CBS.log; None = they do not say. sfc checks the files
/// in groups of 100, each with its own "Verify complete": a run that stopped partway has some of
/// them, so "nothing wrong" and "all repaired" need every group closed and sfc at 100 %
/// (`finished`; also true when its output showed no percentage).
fn cbs_verdict(lines: &[String], finished: bool) -> Option<Verdict> {
    let sr: Vec<String> = lines.iter().filter(|l| l.contains("[SR]")).map(|l| l.to_lowercase()).collect();
    if sr.is_empty() {
        return None;
    }
    let count = |what: &str| sr.iter().filter(|l| l.contains(what)).count();
    let verified = count("verify complete");
    let whole = finished && verified >= count("] verifying ");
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
        return if !all_repaired { Some(SFC_UNFIXABLE) } else { whole.then_some(SFC_FIXED) };
    }
    if !whole {
        return None;
    }
    if !repairs.is_empty() {
        return Some(SFC_FIXED);
    }
    (verified > 0).then_some(SFC_NONE)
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
        assert_eq!(cbs_verdict(&lines, true).unwrap().1, "none");
        // sfc's own output stopped at 40 %
        assert!(cbs_verdict(&lines, false).is_none());
    }

    /// A German run that ended with "konnte den angeforderten Vorgang nicht ausführen" in its second group.
    #[test]
    fn cbs_run_that_stopped_partway() {
        let run = |s: &str| cbs_verdict(&s.lines().map(|l| format!("2026-12-12 10:00:05, Info CSI 0000000a [SR] {l}")).collect::<Vec<_>>(), true).map(|x| x.1);
        assert_eq!(run("Verifying 100 components\nBeginning Verify and Repair transaction\nVerify complete\nVerifying 100 components\nBeginning Verify and Repair transaction"), None);
        assert_eq!(run("Verifying 100 components\nBeginning Verify and Repair transaction\nVerify complete\nVerifying 42 components\nVerify complete"), Some("none"));
        assert_eq!(run("Verifying 100 components\nRepaired file x\\\"bar.dll\"\nVerify complete\nVerifying 100 components"), None);
        assert_eq!(run("Verifying 100 components\nCannot repair member file \"bar.dll\" of X"), Some("unfixable"));
    }

    #[test]
    fn cbs_verdicts() {
        let v = |s: &str| cbs_verdict(&s.lines().map(String::from).collect::<Vec<_>>(), true).map(|x| x.1);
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
