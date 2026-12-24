//! Installer checks before anything runs: SHA-256, digital signature, Microsoft Defender scan.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::util;

pub fn sha256_file(p: &Path) -> Result<String, String> {
    let mut f = File::open(p).map_err(|e| tr!("打不开安装包：{e}", e))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| tr!("读取安装包失败：{e}", e))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub enum SigState {
    Valid,
    NotSigned,
    Bad, // signature present but broken / not trusted
    /// Could not check (e.g. zip archives). Also "UnknownError", which is what Windows reports for
    /// an untrusted or self-signed certificate chain: never treat this as a good signature.
    Unknown,
}

#[derive(Serialize, Clone, Debug)]
pub struct SigInfo {
    pub state: SigState,
    pub signer: String,
    pub detail: String,
    /// The signing certificate's whole subject ("CN=…, O=…, SERIALNUMBER=…, C=JP"); `subject_parts` splits it.
    #[serde(skip)]
    pub subject: String,
}

/// Check the Authenticode signature (works for .exe, .msi, .msix, .dll ...).
pub fn authenticode(p: &Path) -> SigInfo {
    let script = r#"
try {
  $s = Get-AuthenticodeSignature -LiteralPath $env:KU_ARG0 -ErrorAction Stop
  $subj = ''
  if ($s.SignerCertificate) { $subj = $s.SignerCertificate.Subject }
  [pscustomobject]@{ status = $s.Status.ToString(); subject = $subj; msg = $s.StatusMessage } | ConvertTo-Json -Compress
} catch { [pscustomobject]@{ status = 'Error'; subject = ''; msg = $_.Exception.Message } | ConvertTo-Json -Compress }
"#;
    let path = p.to_string_lossy().to_string();
    let out = match util::powershell(script, &[&path], Duration::from_secs(120)) {
        Ok(o) => o.stdout,
        Err(e) => {
            return SigInfo { state: SigState::Unknown, signer: String::new(), detail: e, subject: String::new() };
        }
    };
    let v: serde_json::Value = serde_json::from_str(out.trim()).unwrap_or_default();
    sig_from_json(&v)
}

fn sig_from_json(v: &serde_json::Value) -> SigInfo {
    let status = v["status"].as_str().unwrap_or("").to_string();
    let subject = v["subject"].as_str().unwrap_or("").to_string();
    let signer = cert_cn(&subject);
    let msg = v["msg"].as_str().unwrap_or("").to_string();
    let state = match status.as_str() {
        "Valid" => SigState::Valid,
        "NotSigned" => SigState::NotSigned,
        "UnknownError" | "Error" | "" | "NotSupportedFileFormat" => SigState::Unknown,
        _ => SigState::Bad, // HashMismatch, NotTrusted, Incompatible
    };
    SigInfo { state, signer, detail: if msg.is_empty() { status } else { msg }, subject }
}

/// `authenticode` for several files in one PowerShell run (same order; empty if PowerShell fails).
pub fn authenticode_many(paths: &[PathBuf]) -> Vec<SigInfo> {
    let script = r#"
$out = @()
foreach ($p in ($env:KU_ARG0 -split "`n")) {
  if (-not $p) { continue }
  try {
    $s = Get-AuthenticodeSignature -LiteralPath $p -ErrorAction Stop
    $subj = ''
    if ($s.SignerCertificate) { $subj = $s.SignerCertificate.Subject }
    $out += [pscustomobject]@{ status = $s.Status.ToString(); subject = $subj; msg = $s.StatusMessage }
  } catch { $out += [pscustomobject]@{ status = 'Error'; subject = ''; msg = $_.Exception.Message } }
}
ConvertTo-Json -InputObject @($out) -Compress
"#;
    if paths.is_empty() {
        return vec![];
    }
    let joined = paths.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n");
    let Ok(o) = util::powershell(script, &[&joined], Duration::from_secs(180)) else { return vec![] };
    let v: serde_json::Value = serde_json::from_str(o.stdout.trim()).unwrap_or_default();
    v.as_array().map(|a| a.iter().map(sig_from_json).collect()).unwrap_or_default()
}

/// "CN=NVIDIA Corporation, O=..." -> "NVIDIA Corporation". A name with a comma is quoted
/// (`CN="MICRO-STAR INTERNATIONAL CO., LTD.", O=…`, MSI Afterburner; `CN="NZXT, Inc."`), so the
/// subject is split only at commas outside quotes; `""` inside quotes is one quote.
fn cert_cn(subject: &str) -> String {
    for (key, value) in subject_parts(subject) {
        if key == "CN" {
            return value;
        }
    }
    subject.to_string()
}

/// A certificate subject as (key, value) pairs in order, split at commas outside quotes, a quoted
/// value unquoted: `CN="Open Source Developer, Noriyuki Miyazaki", C=JP` → [("CN", "Open Source
/// Developer, Noriyuki Miyazaki"), ("C", "JP")]. A comma inside a quoted value never starts a pair.
pub fn subject_parts(subject: &str) -> Vec<(String, String)> {
    let mut parts = vec![String::new()];
    let mut quoted = false;
    for c in subject.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                parts.last_mut().unwrap().push(c);
            }
            ',' if !quoted => parts.push(String::new()),
            _ => parts.last_mut().unwrap().push(c),
        }
    }
    parts
        .iter()
        .filter_map(|part| {
            let (key, value) = part.split_once('=')?;
            let value = value.trim();
            let value = value.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(value);
            Some((key.trim().to_string(), value.replace("\"\"", "\"")))
        })
        .collect()
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub enum ScanState {
    Clean,
    Threat,
    Unavailable,
}

#[derive(Serialize, Clone, Debug)]
pub struct ScanInfo {
    pub state: ScanState,
    pub detail: String,
}

/// "4.18.26110.10-0", a folder of Defender's platform, as numbers. None for the folders beside them
/// (`Temp`, and `CurrentVersion`, a junction to one of them).
fn platform_version(name: &str) -> Option<Vec<u64>> {
    let v: Vec<u64> = name.split(['.', '-']).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (v.len() >= 4).then_some(v)
}

/// The newest of Defender's platform folders, compared as numbers: as text "….9-0" comes after
/// "….10-0", which gave the old program right after an update.
fn newest_platform(names: impl Iterator<Item = String>) -> Option<String> {
    names.filter_map(|n| Some((platform_version(&n)?, n))).max().map(|(_, n)| n)
}

pub(crate) fn mpcmdrun() -> Option<PathBuf> {
    // Prefer the newest platform folder (kept up to date by Defender itself).
    let plat = PathBuf::from(util::env("ProgramData")).join(r"Microsoft\Windows Defender\Platform");
    if let Ok(rd) = std::fs::read_dir(&plat) {
        let with_exe = rd.flatten().filter(|e| e.path().join("MpCmdRun.exe").exists()).filter_map(|e| e.file_name().into_string().ok());
        if let Some(d) = newest_platform(with_exe) {
            return Some(plat.join(d).join("MpCmdRun.exe"));
        }
    }
    let p = PathBuf::from(util::env("ProgramFiles")).join(r"Windows Defender\MpCmdRun.exe");
    if p.exists() { Some(p) } else { None }
}

/// Scan one file with Microsoft Defender. A detected threat is quarantined by Defender.
/// The progress line while Defender scans `p`. A big package takes minutes (ChatGPT's 26.1212.5555.0
/// MSIX: about 4 minutes on the 5980HX, 2026-12-17), so say so instead of looking stuck.
pub fn scan_message(p: &Path) -> String {
    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    if size >= 100 << 20 {
        tr!("正在用 Microsoft Defender 扫描（{size}，大的安装包要几分钟）…", size = crate::util::fmt_size(size))
    } else {
        tr!("正在用 Microsoft Defender 扫描…")
    }
}

pub fn defender_scan(p: &Path) -> ScanInfo {
    let Some(exe) = mpcmdrun() else {
        return ScanInfo { state: ScanState::Unavailable, detail: tr!("这台电脑上没有 Microsoft Defender") };
    };
    let path = p.to_string_lossy().to_string();
    let o = match util::run(
        &exe.to_string_lossy(),
        &["-Scan", "-ScanType", "3", "-File", &path],
        Duration::from_secs(900),
    ) {
        Ok(o) => o,
        Err(e) => return ScanInfo { state: ScanState::Unavailable, detail: e },
    };
    // a file Defender has quarantined can't be opened any more
    judge_scan(o.code, &format!("{}\n{}", o.stdout, o.stderr), File::open(p).is_ok())
}

/// The error code in MpCmdRun's output ("CmdTool: Failed with hr = 0x800106BA. Check C:\…").
pub(crate) fn hresult_in(out: &str) -> Option<&str> {
    out.split(|c: char| !c.is_ascii_alphanumeric()).find(|w| {
        w.len() == 10 && w.get(..3).is_some_and(|h| h.eq_ignore_ascii_case("0x8")) && w[2..].bytes().all(|b| b.is_ascii_hexdigit())
    })
}

/// MpCmdRun's result. Its exit codes don't tell enough: 0 is "nothing found" but also "found and
/// removed", 2 is "found, not removed" but also "the scan failed" (Microsoft's documentation of
/// `-Scan`): where another antivirus has switched Defender off, every scan ends with 2 and "Failed
/// with hr = 0x800106BA", which counted as a threat, so every clean installer was refused. So a
/// failure is one only when the output gives its error code and names no threat, and the file is
/// still there; any other 2 stays a threat.
fn judge_scan(code: Option<i32>, out: &str, file_there: bool) -> ScanInfo {
    // "Threat                  : Virus:DOS/EICAR_Test_File", or "Scanning … found 1 threats."
    let found = |l: &str| {
        let w: Vec<&str> = l.split_whitespace().collect();
        w.windows(3).any(|w| w[0] == "found" && w[1] != "no" && w[1] != "0" && w[2].starts_with("threat"))
    };
    let threat = out.lines().map(str::trim).find(|l| l.contains("Threat") || l.contains("威胁") || found(l)).map(str::to_string); // i18n-ignore: MpCmdRun output
    let failed = hresult_in(out);
    let bad = |t: Option<String>| {
        let threat = t.unwrap_or_else(|| tr!("发现威胁"));
        ScanInfo { state: ScanState::Threat, detail: tr!("Microsoft Defender 发现威胁：{threat}", threat) }
    };
    let unavailable = |code: String| ScanInfo { state: ScanState::Unavailable, detail: tr!("Defender 没能扫描（代码 {code}，可能装了别的杀毒软件，它会在运行时实时检查）", code) };
    match code {
        // removed by Defender: the output names it, or the file is gone
        Some(0) if !file_there || out.lines().any(|l| found(l) || l.trim_start().starts_with("Threat ")) => bad(threat),
        Some(0) => ScanInfo { state: ScanState::Clean, detail: tr!("Microsoft Defender 扫描：未发现威胁") },
        Some(2) => match failed {
            Some(hr) if threat.is_none() && file_there => unavailable(hr.to_string()),
            _ => bad(threat),
        },
        _ => unavailable(code.map(|c| format!("0x{:08X}", c as u32)).unwrap_or_else(|| "?".into())),
    }
}

pub fn sha1_file(p: &Path) -> Result<String, String> {
    use sha1::Sha1;
    let mut f = File::open(p).map_err(|e| tr!("打不开文件：{e}", e))?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| tr!("读取文件失败：{e}", e))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

#[cfg(test)]
mod tests {
    use super::{ScanState, judge_scan, newest_platform};

    #[test]
    fn newest_platform_by_number() {
        let pick = |names: &[&str]| newest_platform(names.iter().map(|n| n.to_string()));
        assert_eq!(pick(&["4.18.26110.9-0", "4.18.26110.10-0", "4.18.26100.4-0"]).as_deref(), Some("4.18.26110.10-0"));
        assert_eq!(pick(&["4.18.9999.1-0", "4.18.26110.9-0"]).as_deref(), Some("4.18.26110.9-0"));
        assert_eq!(pick(&["4.18.26110.10-0", "4.18.26110.10-1"]).as_deref(), Some("4.18.26110.10-1"));
        // what else sits in that folder on Windows 11 26300 (13900KS, 2026-12-23)
        assert_eq!(pick(&["CurrentVersion", "Temp", "4.18.26100.4-0"]).as_deref(), Some("4.18.26100.4-0"));
        assert_eq!(pick(&["CurrentVersion", "Temp"]), None);
    }

    #[test]
    fn a_failed_scan_is_no_threat() {
        let state = |code, out: &str, there| judge_scan(code, out, there).state;
        let failed = "Scan starting...\r\nCmdTool: Failed with hr = 0x800106BA. Check C:\\Users\\k\\AppData\\Local\\Temp\\MpCmdRun.log for more information\r\n";
        let r = judge_scan(Some(2), failed, true);
        assert!(r.state == ScanState::Unavailable && r.detail.contains("0x800106BA"), "{r:?}");
        // the file went away meanwhile, or nothing says what failed: still refused
        assert!(state(Some(2), failed, false) == ScanState::Threat);
        assert!(state(Some(2), "", true) == ScanState::Threat);
        let eicar = "Scan starting...\r\nScan finished.\r\nScanning C:\\x\\eicar.com found 1 threats.\r\n\r\n<===========================LIST OF DETECTED THREATS==========================>\r\n----------------------------- Threat information ------------------------------\r\nThreat                  : Virus:DOS/EICAR_Test_File\r\n";
        assert!(state(Some(2), eicar, true) == ScanState::Threat);
        assert!(state(Some(2), &format!("{eicar}{failed}"), true) == ScanState::Threat, "a threat wins over an error code");
        // code 0 is also "found and removed"
        assert!(state(Some(0), eicar, true) == ScanState::Threat);
        assert!(state(Some(0), "", false) == ScanState::Threat);
        assert!(state(Some(0), "Scan starting...\r\nScan finished.\r\nScanning C:\\x\\a.exe found no threats.\r\n", true) == ScanState::Clean);
        assert!(state(Some(5), "", true) == ScanState::Unavailable && state(None, "", true) == ScanState::Unavailable);
    }

    /// Run it from PowerShell 7 too: pwsh's PSModulePath must not reach Windows PowerShell.
    #[test]
    #[ignore]
    fn live_signature() {
        let s = super::authenticode(std::path::Path::new(r"C:\Windows\explorer.exe"));
        println!("signer={} detail={}", s.signer, s.detail);
        assert!(s.state == super::SigState::Valid);
    }

    #[test]
    #[ignore]
    fn live_signature_many() {
        let v = super::authenticode_many(&[r"C:\Windows\explorer.exe".into(), r"C:\Windows\notepad.exe".into()]);
        for s in &v {
            println!("{:?} {} {}", s.state, s.signer, s.detail);
        }
        assert_eq!(v.len(), 2);
        assert!(v.iter().all(|s| s.state == super::SigState::Valid));
    }

    #[test]
    fn certificate_names() {
        use super::cert_cn;
        assert_eq!(cert_cn("CN=NVIDIA Corporation, OU=2-J, O=NVIDIA Corporation, L=Santa Clara, S=California, C=US"), "NVIDIA Corporation");
        // a name with a comma is quoted (MSI Afterburner, NZXT CAM on the 13900KS test PC)
        assert_eq!(cert_cn(r#"CN="MICRO-STAR INTERNATIONAL CO., LTD.", O="MICRO-STAR INTERNATIONAL CO., LTD.", L=New Taipei City, C=TW"#), "MICRO-STAR INTERNATIONAL CO., LTD.");
        assert_eq!(cert_cn(r#"CN="NZXT, Inc.", O="NZXT, Inc.", L=City of Industry, S=California, C=US"#), "NZXT, Inc.");
        assert_eq!(cert_cn(r#"O="A, B", CN="Say ""Hi"", Ltd.""#), r#"Say "Hi", Ltd."#);
        // CrystalDiskMark 8.0.5's (Certum, 2024) and 9.0.3's (GlobalSign EV, 2025) certificates
        assert_eq!(cert_cn(r#"CN="Open Source Developer, Noriyuki Miyazaki", O=Open Source Developer, L=Sapporo, S=Hokkaido, C=JP"#), "Open Source Developer, Noriyuki Miyazaki");
        let ev = r#"CN=CrystalMark Inc., O=CrystalMark Inc., STREET="5-31-1, Minami 2-Jo Nishi", L="Sapporo, Chuo-ku", S=Hokkaido, C=JP, OID.1.3.6.1.4.1.311.60.2.1.3=JP, SERIALNUMBER=430001093727, OID.2.5.4.15=Private Organization"#;
        let parts = super::subject_parts(ev);
        assert!(parts.contains(&("SERIALNUMBER".to_string(), "430001093727".to_string())));
        assert!(parts.contains(&("STREET".to_string(), "5-31-1, Minami 2-Jo Nishi".to_string())));
        assert_eq!(parts.len(), 9);
        // a serial number inside a quoted name is part of that name, not a field of its own
        let fake = super::subject_parts(r#"CN="CrystalMark Inc., SERIALNUMBER=430001093727", C=JP"#);
        assert!(!fake.iter().any(|(k, _)| k == "SERIALNUMBER"));
        // the comparison of publishers still matches names cut at the comma by the old parser
        assert!(crate::trust::same_publisher("MICRO-STAR INTERNATIONAL CO.", "MICRO-STAR INTERNATIONAL CO., LTD."));
        assert!(crate::trust::same_publisher("NZXT", "NZXT, Inc."));
    }
}
