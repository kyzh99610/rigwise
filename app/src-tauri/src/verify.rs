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
            return SigInfo { state: SigState::Unknown, signer: String::new(), detail: e };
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
    SigInfo { state, signer, detail: if msg.is_empty() { status } else { msg } }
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
    for part in &parts {
        if let Some(cn) = part.trim().strip_prefix("CN=") {
            let cn = cn.trim();
            let cn = cn.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(cn);
            return cn.replace("\"\"", "\"");
        }
    }
    subject.to_string()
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

fn mpcmdrun() -> Option<PathBuf> {
    // Prefer the newest platform folder (kept up to date by Defender itself).
    let plat = PathBuf::from(util::env("ProgramData")).join(r"Microsoft\Windows Defender\Platform");
    if let Ok(rd) = std::fs::read_dir(&plat) {
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.join("MpCmdRun.exe").exists()).collect();
        dirs.sort();
        if let Some(d) = dirs.pop() {
            return Some(d.join("MpCmdRun.exe"));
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
    match o.code {
        Some(0) => ScanInfo { state: ScanState::Clean, detail: tr!("Microsoft Defender 扫描：未发现威胁") },
        Some(2) => {
            let threat = o
                .stdout
                .lines()
                .find(|l| l.contains("Threat") || l.contains("威胁")) // i18n-ignore: MpCmdRun output
                .map(|l| l.trim().to_string())
                .unwrap_or_else(|| tr!("发现威胁"));
            ScanInfo { state: ScanState::Threat, detail: tr!("Microsoft Defender 发现威胁：{threat}", threat) }
        }
        _ => {
            let code = o.code.map(|c| format!("0x{:08X}", c as u32)).unwrap_or_else(|| "?".into());
            ScanInfo { state: ScanState::Unavailable, detail: tr!("Defender 没能扫描（代码 {code}，可能装了别的杀毒软件，它会在运行时实时检查）", code) }
        }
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
        // the comparison of publishers still matches names cut at the comma by the old parser
        assert!(crate::trust::same_publisher("MICRO-STAR INTERNATIONAL CO.", "MICRO-STAR INTERNATIONAL CO., LTD."));
        assert!(crate::trust::same_publisher("NZXT", "NZXT, Inc."));
    }
}
