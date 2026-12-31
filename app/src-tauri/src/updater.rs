//! RigWise updating itself from its own GitHub releases.
//!
//! Check: GitHub's "latest release" of this repository (drafts and pre-releases are never offered),
//! at start-up after a minute and then every 6 hours while the setting `auto_update` is on, or when
//! the user clicks 检查更新. The installer is downloaded into the downloads folder (the SYSTEM +
//! Administrators-only %ProgramData%\RigWise\downloads when elevated) and must pass, in order:
//! 1. our own minisign signature (`update-public-key.txt`; the private key exists only as a secret
//!    of the GitHub environment `release`, which only v* tags can use, and only the owner can create
//!    v* tags), whose trusted comment must name exactly this file and version, so an older signed
//!    installer can't be passed off as a newer one;
//! 2. the SHA-256 GitHub lists for the file;
//! 3. an Authenticode signature that isn't broken, and once this exe is code-signed, the same
//!    publisher (`trust::same_publisher`);
//! 4. a Defender scan (setting `defender_scan`).
//!
//! Installing needs the user's click (重启并更新). Right before the installer starts, the file is
//! opened without write or delete sharing and checked again through that handle, so nothing can
//! swap it in between; the started installer keeps it mapped after that. The installer runs in
//! passive update mode (`/P /UPDATE /R`: progress window only, keeps the user's shortcut choices,
//! starts RigWise again when done); `i18n::keep_installer_language` makes sure it has a language
//! saved, or it would stop at its language question. A copy running with normal rights starts it
//! through UAC (`elevation::run_as_admin`): the per-machine installer needs administrator rights,
//! and CreateProcess refuses it with error 740 (seen with 0.7.6 → 0.7.7 on 2026-12-17).

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

use crate::settings;
use crate::util::{self, log};
use crate::verify::{self, SigState};

const RELEASES_API: &str = "https://api.github.com/repos/kyzh99610/rigwise/releases/latest";
const RELEASES_PAGE: &str = "https://github.com/kyzh99610/rigwise/releases";
/// The GitHub account every release and file must belong to (`our_release`).
const ACCOUNT: &str = "kyzh99610";
/// minisign public key of the release signing key. README shows it for checking a download by hand
/// (`minisign -Vm RigWise_x.y.z_x64-setup.exe -P <key>`); the release workflow refuses to sign with
/// any other key.
const PUBLIC_KEY: &str = include_str!("../update-public-key.txt");
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// The next check after one that the connection ended.
const CHECK_AGAIN: Duration = Duration::from_secs(30 * 60);
/// Pauses before a step of a check that the connection ended is tried again, in seconds. On a line that
/// loses packets one check in two failed, and the user had to press 检查更新 again (7945HX and
/// 9800X3D + 5070 Ti, 2026-12-23).
const RETRY_AFTER: [u64; 3] = crate::drivers::RETRY_AFTER;
const MAX_INSTALLER: u64 = 300 << 20;
const UPDATE_DIR: &str = "rigwise-update";
const PENDING_FILE: &str = "update-pending.json";

/// What the window shows. `phase` is a stable id; `message` is already translated.
#[derive(Serialize, Clone, Default, Debug)]
pub struct Status {
    /// The running version.
    pub current: String,
    /// "idle" | "checking" | "up_to_date" | "downloading" | "verifying" | "ready" | "manual" | "failed"
    pub phase: String,
    /// The newest published version (when known).
    pub version: String,
    /// Release notes of `version`, as plain text.
    pub notes: String,
    /// Release page (for "manual").
    pub page: String,
    pub percent: f64,
    pub message: String,
    /// With "ready": why no antivirus looked at the installer, "" = one did (trust.rs `scan`). The
    /// window asks about it before it installs.
    pub unscanned: String,
    /// Local time of the last finished check.
    pub checked: String,
    /// Set on the first start after RigWise updated itself: the version it updated to.
    pub updated_to: String,
    /// Empty if this copy can install updates, otherwise why not (development build, not the installed copy).
    pub cannot_install: String,
    /// A check runs now; with a version already downloaded `phase` stays "ready" meanwhile.
    pub checking: bool,
}

struct Ready {
    version: String,
    path: PathBuf,
    sig: String,
    sha256: String,
    notes: String,
    unscanned: String,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
static READY: Mutex<Option<Ready>> = Mutex::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The still newer version 重启并更新 last went to download instead of installing. A later click that
/// finds it again (its download or its checks failed, and the window went back to the one that is
/// here) installs the downloaded version, instead of fetching the same failing file on every click.
static DEFERRED_TO: Mutex<Option<String>> = Mutex::new(None);

fn initial() -> Status {
    Status {
        current: env!("CARGO_PKG_VERSION").into(),
        phase: "idle".into(),
        page: RELEASES_PAGE.into(),
        cannot_install: install_supported().err().unwrap_or_default(),
        ..Default::default()
    }
}

pub fn status() -> Status {
    let s = STATUS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(initial).clone();
    localized(s)
}

/// The texts of a settled state in the language of the moment: `message` was made when the state
/// was reached, and after a language switch the window reloads while this status stays. (A
/// failure's message is the error itself and stays as it was.)
/// The status line of a downloaded version; `unscanned` as in `Status`.
fn ready_message(version: &str, unscanned: &str) -> String {
    if unscanned.is_empty() {
        tr!("新版本 {version} 已下载好并通过检查，点“重启并更新”就能装上", version)
    } else {
        tr!("新版本 {version} 已下载好，机灵的更新签名正确，但没查过病毒：{why}", version, why = unscanned)
    }
}

fn localized(mut s: Status) -> Status {
    let version = s.version.clone();
    match s.phase.as_str() {
        "up_to_date" => s.message = tr!("已经是最新版本"),
        "ready" => s.message = ready_message(&version, &s.unscanned),
        "manual" => s.message = tr!("新版本 {version} 已发布，但它没有机灵的更新签名，不能自动安装。请到发布页手动下载。", version),
        _ => {}
    }
    s.cannot_install = install_supported().err().unwrap_or_default();
    s
}

fn set(app: Option<&AppHandle>, f: impl FnOnce(&mut Status)) {
    let s = {
        let mut g = STATUS.lock().unwrap_or_else(|e| e.into_inner());
        let s = g.get_or_insert_with(initial);
        f(s);
        s.clone()
    };
    if let Some(app) = app {
        let _ = app.emit("update", &localized(s));
    }
}

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M").to_string()
}

// ------------------------------------------------------------------ versions and names

/// "x.y.z" with numbers only (it ends up in a file name), else None.
fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let mut it = v.split('.');
    let mut num = || it.next().filter(|p| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))?.parse().ok();
    let r = (num()?, num()?, num()?);
    if it.next().is_some() { None } else { Some(r) }
}

fn newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// The installer among a release's files: `<program>_<version>_x64-setup.exe`. The program's name in
/// front may change one day, and copies from before must still update: what makes a file ours is the
/// signature, which names it. Letters and digits only, since it becomes a file name on this PC.
fn installer_name<'a>(files: impl Iterator<Item = &'a str>, version: &str) -> Option<&'a str> {
    let end = format!("_{version}_x64-setup.exe");
    files
        .filter(|f| f.strip_suffix(end.as_str()).is_some_and(|p| (1..=40).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric())))
        .min_by_key(|f| !f.starts_with("RigWise_"))
}

/// A release page or file of this account. The repository's name isn't checked: when it changes,
/// GitHub forwards the old address, but its answer names every file by the new one (seen with
/// twitter/bootstrap, now twbs/bootstrap, 2026-12-23).
fn our_release(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    let path: Vec<&str> = u.path_segments().map(|s| s.collect()).unwrap_or_default();
    u.scheme() == "https" && u.host_str() == Some("github.com") && u.port().is_none() && path.len() >= 3 && path[0] == ACCOUNT && path[2] == "releases"
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

/// The trusted comment the release workflow signs (scripts/sign-update.py builds the same text).
fn trusted_comment(file: &str, version: &str) -> String {
    format!("file:{file} version:{version}")
}

// ------------------------------------------------------------------ checks

/// Our own release signature, the file it names, and GitHub's SHA-256 (if listed).
fn verify_bytes(data: &[u8], sig_text: &str, file: &str, version: &str, sha256: &str, public_key: &str) -> Result<(), String> {
    let pk = minisign_verify::PublicKey::from_base64(public_key.trim()).map_err(|e| tr!("内置的更新公钥坏了：{e}", e))?;
    let sig = minisign_verify::Signature::decode(sig_text).map_err(|_| tr!("更新签名的格式不对"))?;
    pk.verify(data, &sig, false)
        .map_err(|_| tr!("更新签名对不上：这个安装包不是机灵官方发布的，或者下载时损坏了"))?;
    let expected = trusted_comment(file, version);
    if sig.trusted_comment() != expected {
        return Err(tr!("更新签名属于别的文件（{actual}），不是 {expected}", actual = sig.trusted_comment(), expected));
    }
    if !sha256.is_empty() && hex::encode(Sha256::digest(data)) != sha256 {
        return Err(tr!("安装包的 SHA-256 和 GitHub 上登记的不一致"));
    }
    Ok(())
}

/// A broken signature is refused; once the running exe is code-signed, the installer must be signed
/// by the same publisher.
fn check_authenticode(new: &verify::SigInfo, current: Option<&verify::SigInfo>) -> Result<(), String> {
    if new.state == SigState::Bad {
        return Err(tr!("安装包的数字签名是坏的（{detail}），已拒绝", detail = new.detail));
    }
    if let Some(cur) = current.filter(|c| c.state == SigState::Valid) {
        if new.state != SigState::Valid || !crate::trust::same_publisher(&cur.signer, &new.signer) {
            let actual = if new.state == SigState::Valid { new.signer.clone() } else { tr!("没有有效签名") };
            return Err(tr!("新安装包的签名者（{actual}）和正在用的机灵（{expected}）不一样，已拒绝", actual, expected = cur.signer));
        }
    }
    Ok(())
}

fn running_exe_signature() -> Option<verify::SigInfo> {
    std::env::current_exe().ok().map(|p| verify::authenticode(&p))
}

/// Every check on a downloaded installer. Returns the lines for the log, and why no antivirus looked
/// at it ("" = one did, or the scan is off): RigWise's own signature on the file still holds then, so
/// it is kept and the user decides (`install`).
fn verify_file(path: &Path, sig: &str, version: &str, sha256: &str, scan: bool) -> Result<(Vec<String>, String), String> {
    let mut lines = Vec::new();
    let data = fs::read(path).map_err(|e| tr!("读取安装包失败：{e}", e))?;
    verify_bytes(&data, sig, &name_of(path), version, sha256, PUBLIC_KEY)?;
    lines.push(tr!("✔ 机灵的更新签名正确"));
    if !sha256.is_empty() {
        lines.push(tr!("✔ SHA-256 和 GitHub 上登记的一致"));
    }
    let auth = verify::authenticode(path);
    check_authenticode(&auth, running_exe_signature().as_ref())?;
    lines.push(match auth.state {
        SigState::Valid => tr!("✔ 数字签名有效：{signer}", signer = auth.signer),
        _ => tr!("ℹ 安装包没有代码签名证书（机灵目前的版本都还没有）"),
    });
    let mut unscanned = String::new();
    if scan && settings::load().defender_scan {
        match crate::trust::scan(path) {
            crate::trust::Scan::Fine(line) => lines.push(line),
            crate::trust::Scan::Threat(d) => return Err(d),
            crate::trust::Scan::NotScanned(why) => {
                lines.push(format!("⚠ {why}"));
                unscanned = why;
            }
        }
    }
    Ok((lines, unscanned))
}

// ------------------------------------------------------------------ GitHub

struct Asset {
    name: String,
    url: String,
    size: u64,
    sha256: String,
}

struct Release {
    version: String,
    notes: String,
    page: String,
    installer: Option<Asset>,
    signature: Option<Asset>,
}

fn http() -> Result<reqwest::blocking::Client, String> {
    crate::drivers::http()
}

/// Strip what the release notes template leaves for the maintainer (HTML comments), cap the length.
/// The text holds every language; the window shows its own part (main.ts `notesText`).
fn clean_notes(body: &str) -> String {
    let mut s = String::new();
    let mut rest = body;
    while let Some(i) = rest.find("<!--") {
        s.push_str(&rest[..i]);
        rest = match rest[i..].find("-->") {
            Some(j) => &rest[i + j + 3..],
            None => "",
        };
    }
    s.push_str(rest);
    let s = s.replace("\r\n", "\n");
    let s = s.trim();
    if s.chars().count() > 12000 { format!("{}…", s.chars().take(12000).collect::<String>()) } else { s.to_string() }
}

fn parse_release(v: &serde_json::Value) -> Result<Release, String> {
    let tag = v["tag_name"].as_str().unwrap_or("");
    let version = tag.strip_prefix('v').unwrap_or(tag).to_string();
    if parse_version(&version).is_none() {
        return Err(tr!("GitHub 上最新版本的编号看不懂：{tag}", tag));
    }
    let files = v["assets"].as_array().map(Vec::as_slice).unwrap_or_default();
    let asset = |name: &str| -> Option<Asset> {
        let a = files.iter().find(|a| a["name"].as_str() == Some(name))?;
        let url = a["browser_download_url"].as_str()?.to_string();
        if !our_release(&url) {
            return None;
        }
        let sha256 = a["digest"].as_str().unwrap_or("").strip_prefix("sha256:").unwrap_or("").to_lowercase();
        let sha256 = if sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()) { sha256 } else { String::new() };
        Some(Asset { name: name.into(), url, size: a["size"].as_u64().unwrap_or(0), sha256 })
    };
    let name = installer_name(files.iter().filter_map(|a| a["name"].as_str()), &version).unwrap_or_default();
    Ok(Release {
        notes: clean_notes(v["body"].as_str().unwrap_or("")),
        page: v["html_url"].as_str().filter(|u| our_release(u)).unwrap_or(RELEASES_PAGE).to_string(),
        installer: asset(name),
        signature: asset(&format!("{name}.minisig")),
        version,
    })
}

fn latest_release() -> Result<Release, String> {
    latest_release_within(Duration::from_secs(30))
}

fn latest_release_within(timeout: Duration) -> Result<Release, String> {
    let resp = http()?
        .get(RELEASES_API)
        .header("Accept", "application/vnd.github+json")
        .timeout(timeout)
        .send()
        .map_err(|e| tr!("连接 GitHub 失败：{e}", e = crate::drivers::web_error(e)))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        // the releases have moved or are gone: anything but "already the newest version"
        return Err(tr!("GitHub 上找不到机灵的发布页（404）"));
    }
    let v: serde_json::Value = resp
        .error_for_status()
        .map_err(|e| tr!("连接 GitHub 失败：{e}", e))?
        .json()
        .map_err(|e| tr!("GitHub 返回的数据看不懂：{e}", e = crate::drivers::web_error(e)))?;
    parse_release(&v)
}

/// github.com, or GitHub's download servers it redirects to.
fn github_host(url: &str) -> bool {
    crate::drivers::https_host_in(url, &["github.com", "githubusercontent.com"])
}

fn fetch_signature(a: &Asset) -> Result<String, String> {
    let resp = http()?
        .get(&a.url)
        .timeout(Duration::from_secs(60))
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| tr!("下载更新签名失败：{e}", e = crate::drivers::web_error(e)))?;
    if !github_host(resp.url().as_str()) {
        return Err(tr!("下载地址被跳转到了非官方网站（{host}），已停止下载", host = crate::drivers::url_host(resp.url().as_str())));
    }
    let mut text = String::new();
    resp.take(4096).read_to_string(&mut text).map_err(|e| tr!("下载更新签名失败：{e}", e = crate::drivers::read_error(e)))?;
    Ok(text)
}

/// The installer, into `dest`. Broken off half-way, it goes on where it was (`drivers::fetch`).
fn download(app: Option<&AppHandle>, a: &Asset, dest: &Path, version: &str) -> Result<(), String> {
    use crate::drivers::{fetch, Get, Says};
    if a.size > MAX_INSTALLER {
        return Err(tr!("安装包大得不正常（{size}），已停止", size = util::fmt_size(a.size)));
    }
    // no waiting between tries with a version already downloaded: 重启并更新 waits while a check runs
    let pauses: &[u64] = if ready_file().is_some() { &[] } else { &RETRY_AFTER };
    let g = Get { url: &a.url, dest, allowed: Some(github_host), referer: None, max: MAX_INSTALLER, pauses };
    let mut says = |x: Says| match x {
        Says::Got { got, total, .. } => {
            let total = if total > 0 { total } else { a.size };
            set(app, |s| {
                s.percent = if total > 0 { got as f64 * 100.0 / total as f64 } else { 0.0 };
                s.message = tr!("正在下载机灵 {version}：{got} / {total}", version, got = util::fmt_size(got), total = util::fmt_size(total));
            });
        }
        Says::Again(e, n) => {
            log(&format!("update check: {e}; again in {n} s"));
            set(app, |s| s.message = tr!("{e}。{n} 秒后自动再试…", e, n));
        }
    };
    fetch(&g, &mut says, &|| false).map(|_| ()).map_err(|e| e.unwrap_or_default())
}

/// Remove downloaded updates (all but the file names in `keep`), in every downloads folder we can reach.
fn remove_downloads(keep: &[&str]) {
    for (base, rel) in util::download_roots() {
        util::remove_files_under(&base, &rel.join(UPDATE_DIR), keep);
    }
}

// ------------------------------------------------------------------ check / download

/// One step of a check (the lookup, the signature), tried again when the connection
/// ended it. Not with a version already downloaded: 重启并更新 waits while a check runs.
fn patiently<T>(app: Option<&AppHandle>, pauses: &[u64], step: impl Fn() -> Result<T, String>) -> Result<T, String> {
    crate::drivers::again(if ready_file().is_some() { &[] } else { pauses }, step, |e, n| {
        log(&format!("update check: {e}; again in {n} s"));
        set(app, |s| s.message = tr!("{e}。{n} 秒后自动再试…", e, n));
    })
}

/// Look for a newer release; download and check it if there is one. Nothing is installed here.
/// True when the connection ended it, so the next one shouldn't wait six hours.
pub fn check(app: Option<&AppHandle>) -> bool {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return false; // a check is already running
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            set(None, |s| s.checking = false);
            RUNNING.store(false, Ordering::SeqCst);
        }
    }
    let _done = Done;
    set(app, |s| {
        s.checking = true;
        if s.phase != "ready" {
            s.phase = "checking".into();
            s.percent = 0.0;
        }
        s.message = tr!("正在检查新版本…");
    });
    let net = crate::drivers::network_errors();
    let result = check_inner(app);
    let offline = result.is_err() && crate::drivers::network_errors() != net;
    if let Err(e) = &result {
        log(&tr!("检查机灵新版本失败：{e}", e));
        // a new version already downloaded and checked stays ready: a check that failed later
        // (offline for a while), or the download of a still newer one, must not take away the
        // 重启并更新 button of the one that is here
        if !back_to_ready(app) {
            set(app, |s| {
                s.phase = "failed".into();
                s.message = e.clone();
                s.checked = now();
            });
        }
    }
    set(app, |s| s.checking = false);
    offline
}

/// Show the downloaded and checked version as ready again (after a check that failed on the way),
/// if its file is still there.
fn back_to_ready(app: Option<&AppHandle>) -> bool {
    let ready = READY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|r| r.path.is_file())
        .map(|r| (r.version.clone(), r.notes.clone(), r.unscanned.clone()));
    let Some((version, notes, unscanned)) = ready else { return false };
    set(app, |s| {
        s.phase = "ready".into();
        s.percent = 100.0;
        s.message = ready_message(&version, &unscanned);
        s.unscanned = unscanned;
        s.version = version;
        s.notes = notes;
    });
    true
}

/// The file name of the version downloaded and checked, if there is one.
fn ready_file() -> Option<String> {
    READY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|r| name_of(&r.path))
}

fn check_inner(app: Option<&AppHandle>) -> Result<(), String> {
    let current = env!("CARGO_PKG_VERSION");
    let rel = match patiently(app, &RETRY_AFTER, latest_release)? {
        r if newer(&r.version, current) => r,
        found => {
            remove_downloads(&[]);
            *READY.lock().unwrap_or_else(|e| e.into_inner()) = None;
            set(app, |s| {
                s.phase = "up_to_date".into();
                s.version = found.version;
                s.notes.clear();
                s.message = tr!("已经是最新版本");
                s.checked = now();
            });
            return Ok(());
        }
    };
    let version = rel.version.clone();
    let ready_already = READY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        // one that no antivirus could look at is scanned again with every check
        .is_some_and(|r| r.version == version && r.path.is_file() && r.unscanned.is_empty());
    if ready_already {
        set(app, |s| {
            s.phase = "ready".into();
            s.message = ready_message(&version, &s.unscanned);
            s.version = version.clone();
            s.checked = now();
        });
        return Ok(());
    }
    let (Some(installer), Some(sig_asset)) = (&rel.installer, &rel.signature) else {
        log(&tr!("机灵 {version} 已发布，但没有更新签名，只能手动下载", version));
        set(app, |s| {
            s.phase = "manual".into();
            s.version = version.clone();
            s.notes = rel.notes.clone();
            s.page = rel.page.clone();
            s.message = tr!("新版本 {version} 已发布，但它没有机灵的更新签名，不能自动安装。请到发布页手动下载。", version);
            s.checked = now();
        });
        return Ok(());
    };
    // the elevated app runs the installer: only from the admin-only downloads folder
    if util::private_dir().is_none() {
        return Err(tr!("新版本 {version} 已发布，但机灵的下载文件夹权限没设置好，为了安全不自动安装。请点下面的“官方发布页”手动下载。", version));
    }
    let sig = patiently(app, &RETRY_AFTER, || fetch_signature(sig_asset))?;
    let name = installer.name.clone();
    // a version found while an older one is ready (a copy left open for days) replaces it, but the
    // older one stays installable until the newer one has passed every check
    let older = ready_file();
    remove_downloads(&[Some(name.as_str()), older.as_deref()].into_iter().flatten().collect::<Vec<_>>());
    let dir = util::sub_dir("downloads").join(UPDATE_DIR);
    fs::create_dir_all(&dir).map_err(|e| tr!("建不了文件夹：{e}", e))?;
    let path = dir.join(&name);
    // a file left by an earlier run is kept if it still verifies
    let have = path.is_file() && fs::read(&path).is_ok_and(|d| verify_bytes(&d, &sig, &name, &version, &installer.sha256, PUBLIC_KEY).is_ok());
    if !have {
        set(app, |s| {
            s.phase = "downloading".into();
            s.version = version.clone();
            s.notes = rel.notes.clone();
            s.page = rel.page.clone();
            s.percent = 0.0;
            s.message = tr!("发现新版本 {version}，正在后台下载…", version);
        });
        log(&tr!("发现机灵新版本 {version}，开始下载", version));
        let part = dir.join(format!("{name}.part"));
        let r = download(app, installer, &part, &version).and_then(|_| fs::rename(&part, &path).map_err(|e| tr!("无法写入文件：{e}", e)));
        if let Err(e) = r {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
    }
    set(app, |s| {
        s.phase = "verifying".into();
        s.version = version.clone();
        s.notes = rel.notes.clone();
        s.page = rel.page.clone();
        s.message = tr!("正在检查下载的安装包（更新签名、SHA-256、数字签名、病毒扫描）…");
    });
    // Defender scans one thing after the other for us: the safety check first (defender.rs)
    if settings::load().defender_scan && crate::defender::scanning() {
        let checking = status().message;
        set(app, |s| s.message = tr!("新版本 {version} 下载好了，等 Defender 扫完这台电脑再检查它…", version));
        crate::defender::wait_until_done();
        set(app, |s| s.message = checking);
    }
    let unscanned = match verify_file(&path, &sig, &version, &installer.sha256, true) {
        Ok((lines, unscanned)) => {
            for l in &lines {
                log(&tr!("机灵 {version}：{line}", version, line = l));
            }
            unscanned
        }
        Err(e) => {
            let _ = fs::remove_file(&path);
            log(&tr!("机灵 {version} 的安装包没通过检查，已删除：{e}", version, e));
            return Err(tr!("新版本 {version} 的安装包没通过安全检查，已删除：{e}", version, e));
        }
    };
    *READY.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(Ready { version: version.clone(), path, sig, sha256: installer.sha256.clone(), notes: rel.notes.clone(), unscanned: unscanned.clone() });
    remove_downloads(&[&name]);
    set(app, |s| {
        s.phase = "ready".into();
        s.percent = 100.0;
        s.message = ready_message(&version, &unscanned);
        s.unscanned = unscanned;
        s.checked = now();
    });
    Ok(())
}

/// Background checks while the setting is on: the first a minute after start, then every 6 hours.
pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_CHECK_AFTER);
        loop {
            let offline = settings::load().auto_update && status().cannot_install.is_empty() && check(Some(&app));
            std::thread::sleep(if offline { CHECK_AGAIN } else { CHECK_EVERY });
        }
    });
}

// ------------------------------------------------------------------ install

/// The folder the installer put RigWise in: default value of Software\RigWise contributors\RigWise,
/// under HKLM since the per-machine installer (0.6.5), under HKCU for an older per-user install.
pub fn installed_dir() -> Option<PathBuf> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().find_map(|root| {
        let k = winreg::RegKey::predef(root)
            .open_subkey_with_flags(r"Software\RigWise contributors\RigWise", KEY_READ | KEY_WOW64_64KEY)
            .ok()?;
        let v: String = k.get_value("").ok()?;
        let v = v.trim().trim_matches('"');
        (!v.is_empty()).then(|| PathBuf::from(v))
    })
}

/// Is this folder the one the installer put RigWise in?
pub fn installed_here(dir: &Path) -> bool {
    installed_dir().is_some_and(|d| fs::canonicalize(&d).ok().is_some_and(|d| fs::canonicalize(dir).ok() == Some(d)))
}

/// Why this copy can't install an update, if it can't.
fn install_supported() -> Result<(), String> {
    if crate::portable::on() {
        return Err(tr!("U 盘版不会自己更新：在装着机灵的电脑上先更新它，再到“设置 → U 盘版”里重新写一份"));
    }
    if cfg!(debug_assertions) {
        return Err(tr!("这是开发版，不会自动安装更新"));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let here = exe.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    match installed_dir() {
        Some(d) if fs::canonicalize(&d).ok() == fs::canonicalize(&here).ok() => Ok(()),
        Some(d) => Err(tr!("正在用的这份机灵不在安装目录（{dir}）里，没法自动更新", dir = d.display())),
        None => Err(tr!("这份机灵不是用安装包装的，没法自动更新，请到发布页下载")),
    }
}

/// Passive update mode: progress window only, keeps the user's choices, restarts RigWise.
const INSTALLER_ARGS: [&str; 3] = ["/P", "/UPDATE", "/R"];

/// A release newer than `ready` (the version downloaded and checked), looked up right before it
/// is installed. Err when GitHub can't be asked; the caller then installs what it has.
fn newer_than(ready: &str, timeout: Duration) -> Result<Option<String>, String> {
    Ok(Some(latest_release_within(timeout)?.version).filter(|v| newer(v, ready)))
}

/// Check the downloaded installer once more through a handle that keeps others from changing it,
/// start it in passive update mode, then quit (the installer starts RigWise again).
///
/// First it asks GitHub once more whether a still newer version is out: the window offers
/// 重启并更新 for as long as a download is ready, so a copy left open could install a version that
/// has been replaced since (the 8700G's 0.8.3 held 0.8.5 while 0.8.6–0.8.8 came out, and the user
/// went through two restarts and two UAC prompts). Then nothing is installed and `Ok(Some(text))`
/// says that the newer one is being downloaded.
///
/// `unscanned_ok`: the user was told that no antivirus looked at the installer and wants it anyway.
pub fn install(app: &AppHandle, unscanned_ok: bool) -> Result<Option<String>, String> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ: u32 = 0x1;
    install_supported()?;
    if RUNNING.load(Ordering::SeqCst) {
        return Ok(Some(tr!("正在检查新版本，等它完成后再点“重启并更新”")));
    }
    let ready_version = READY.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|r| r.version.clone());
    if let Some(have) = ready_version {
        match newer_than(&have, Duration::from_secs(8)) {
            Ok(Some(version)) if DEFERRED_TO.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(version.as_str()) => {
                log(&tr!("更新的机灵 {version} 刚才没下载成功或没通过检查，这次安装已下载的 {have}", version, have));
            }
            Ok(Some(version)) => {
                *DEFERRED_TO.lock().unwrap_or_else(|e| e.into_inner()) = Some(version.clone());
                log(&tr!("点“重启并更新”时发现更新的机灵 {version}（已下载的是 {have}），先下载它", version = version.clone(), have));
                let a = app.clone();
                std::thread::spawn(move || check(Some(&a)));
                return Ok(Some(tr!("GitHub 上已经有更新的机灵 {version}，正在下载它，下载好并通过检查后再点“重启并更新”", version)));
            }
            Ok(None) => {}
            Err(e) => log(&tr!("安装前没能确认最新版本（{e}），安装已下载的 {version}", e, version = have)),
        }
    }
    let mut held = READY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(why) = held.as_ref().map(|r| r.unscanned.clone()).filter(|w| !w.is_empty() && !unscanned_ok) {
        return Err(tr!("没有安装：{why}，所以没查过这个安装包有没有病毒。请再点一次“重启并更新”，确认后再装", why));
    }
    let ready = held.take();
    drop(held);
    let Some(r) = ready else {
        return Err(tr!("还没有下载好的新版本"));
    };
    // the file failed its checks (damaged or replaced since the download): dropped and downloaded
    // again, never offered once more (0.8.18 review: it went back to "ready" as long as it existed)
    let mut bad_file = false;
    let result = (|| {
        let mut f = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&r.path)
            .map_err(|e| tr!("打不开下载好的安装包：{e}", e))?;
        let mut data = Vec::new();
        f.read_to_end(&mut data).map_err(|e| tr!("读取安装包失败：{e}", e))?;
        if let Err(e) = verify_bytes(&data, &r.sig, &name_of(&r.path), &r.version, &r.sha256, PUBLIC_KEY).and_then(|_| check_authenticode(&verify::authenticode(&r.path), running_exe_signature().as_ref())) {
            bad_file = true;
            return Err(e);
        }
        let marker = serde_json::json!({ "from": env!("CARGO_PKG_VERSION"), "to": r.version });
        let _ = util::write_atomic(&util::data_dir().join(PENDING_FILE), marker.to_string());
        log(&tr!("开始安装机灵 {version}（用户点了“重启并更新”）", version = r.version));
        crate::i18n::keep_installer_language();
        if util::is_admin() {
            std::process::Command::new(&r.path)
                .args(INSTALLER_ARGS)
                .env_remove("WEBVIEW2_USER_DATA_FOLDER")
                .spawn()
                .map_err(|e| tr!("启动安装程序失败：{e}", e))?;
        } else {
            // The per-machine installer (0.6.5 on) needs administrator rights, and CreateProcess
            // refuses it from a normal-rights copy (error 740: after "否" at start, with
            // ask_admin_on_start off, or on a standard account), so ask Windows the UAC way.
            match crate::elevation::run_as_admin(r.path.as_os_str(), &INSTALLER_ARGS.join(" "), None) {
                Ok(child) => child.into_iter().for_each(crate::elevation::close),
                Err(crate::elevation::RelaunchError::Cancelled) => {
                    return Err(tr!("安装更新需要管理员权限，Windows 询问时没有点“是”，这次没有安装"));
                }
                Err(crate::elevation::RelaunchError::Other(e)) => return Err(tr!("启动安装程序失败：{e}", e)),
            }
        }
        drop(f); // the running installer has its file mapped now
        Ok(())
    })();
    if let Err(e) = result {
        log(&tr!("没能安装机灵 {version}：{e}", version = r.version, e));
        if r.path.is_file() && !bad_file {
            *READY.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
            return Err(e);
        }
        if bad_file {
            remove_downloads(&[]);
            set(Some(app), |s| {
                s.phase = "checking".into();
                s.percent = 0.0;
            });
            let a = app.clone();
            std::thread::spawn(move || check(Some(&a)));
            return Err(tr!("下载好的安装包没通过检查（{e}），已经删掉，正在重新下载，好了会再提示你", e));
        }
        // the file is gone (the junk cleaner's 机灵下载残留, for one): download it again
        set(Some(app), |s| {
            s.phase = "checking".into();
            s.percent = 0.0;
        });
        let a = app.clone();
        std::thread::spawn(move || check(Some(&a)));
        return Err(tr!("下载好的新版本安装包已经不在了（可能被清理掉了），正在重新下载，好了会再提示你"));
    }
    EXITING.store(true, Ordering::SeqCst);
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300)); // let the window get the answer first
        app.exit(0);
    });
    Ok(None)
}

/// Set once this copy started its own update's installer and is about to quit: the installer's
/// "please quit" signal then isn't held back by the busy flag `update_install` keeps.
pub static EXITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// At start-up: if the last run started an update, note whether it worked and tidy up.
pub fn after_start() {
    let marker = util::data_dir().join(PENDING_FILE);
    let Ok(text) = fs::read_to_string(&marker) else { return };
    if !util::is_admin() {
        // The installer restarts us (/R) with its own rights, and the elevated copy that follows the
        // UAC question is the one that can clean the admin-only downloads folder: leave it the marker.
        return;
    }
    let _ = fs::remove_file(&marker);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let to = v["to"].as_str().unwrap_or("").to_string();
    let current = env!("CARGO_PKG_VERSION");
    if to == current {
        log(&tr!("已更新到机灵 {version}", version = to));
        remove_downloads(&[]);
        set(None, |s| s.updated_to = to);
    } else {
        log(&tr!("上次的更新（到 {to}）没有装成，现在仍是 {current}", to, current));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made with scripts/sign-update.py and a throw-away test key (not the release key).
    const TEST_KEY: &str = "RWQP6AhsN1lm3eOo2uiQznJ6PeE1rKNj88QDeNmVfhKNeyvO62fDNDJc";
    const TEST_FILE: &[u8] = b"RigWise test installer\r\n";
    const TEST_SIG: &str = "untrusted comment: RigWise update signature
RUQP6AhsN1lm3R2wNPMJTWTWtPhTEIOPzZLxcWUzCKFhYrASehBgOpA86cD96P/TbPMxAcCn++1nMeNGb+DPE05yEGewZu2T0w8=
trusted comment: file:RigWise_9.8.7_x64-setup.exe version:9.8.7
NwgEbdiKdDxqWvQmpiCTAlgIN+Jlh7oVpZm6sMf6iYmgnNtR1PVJYYbKppCjRHuC1Y6/QzhlauCy7LsLWAztDA==
";

    #[test]
    fn versions() {
        assert_eq!(parse_version("0.6.5"), Some((0, 6, 5)));
        assert_eq!(parse_version("10.0.123"), Some((10, 0, 123)));
        for bad in ["0.6", "0.6.5.1", "0.6.x", "0.6.5-beta", "", "..", "0.6.5/../x", "0.-1.2"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
        assert!(newer("0.6.5", "0.6.4"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.6.4", "0.6.4"));
        assert!(!newer("0.6.3", "0.6.4"));
        assert!(!newer("garbage", "0.6.4"));
    }

    #[test]
    fn release_signature() {
        let sha = hex::encode(Sha256::digest(TEST_FILE));
        let check = |data: &[u8], sig: &str, version: &str, sha256: &str, key: &str| verify_bytes(data, sig, &format!("RigWise_{version}_x64-setup.exe"), version, sha256, key);
        assert_eq!(check(TEST_FILE, TEST_SIG, "9.8.7", &sha, TEST_KEY), Ok(()));
        assert_eq!(check(TEST_FILE, TEST_SIG, "9.8.7", "", TEST_KEY), Ok(()));
        // changed file, wrong SHA-256, another version, another key, a broken signature
        assert!(check(b"RigWise test installer\r\nX", TEST_SIG, "9.8.7", "", TEST_KEY).is_err());
        assert!(check(TEST_FILE, TEST_SIG, "9.8.7", &"0".repeat(64), TEST_KEY).is_err());
        assert!(check(TEST_FILE, TEST_SIG, "9.8.8", "", TEST_KEY).is_err());
        assert!(check(TEST_FILE, TEST_SIG, "9.8.7", "", PUBLIC_KEY).is_err());
        assert!(check(TEST_FILE, &TEST_SIG.replace("RUQP", "RUQQ"), "9.8.7", "", TEST_KEY).is_err());
        // a forged trusted comment breaks the global signature
        let forged = TEST_SIG.replace("9.8.7", "9.9.9");
        assert!(check(TEST_FILE, &forged, "9.9.9", "", TEST_KEY).is_err());
        // a file by another name than the one signed
        assert!(verify_bytes(TEST_FILE, TEST_SIG, "Other_9.8.7_x64-setup.exe", "9.8.7", "", TEST_KEY).is_err());
        // the embedded release key parses
        assert!(minisign_verify::PublicKey::from_base64(PUBLIC_KEY.trim()).is_ok());
    }

    /// Held by tests that set or read `READY`: `patiently` doesn't wait while a version is ready.
    static ONE_READY: Mutex<()> = Mutex::new(());

    #[test]
    fn a_lost_connection_is_tried_again() {
        use std::cell::Cell;
        let _one = ONE_READY.lock().unwrap_or_else(|e| e.into_inner());
        let n = Cell::new(0);
        let step = |works_at: i32, network: bool| {
            n.set(0);
            super::patiently(None, &[0, 0], || {
                n.set(n.get() + 1);
                match n.get() {
                    k if k == works_at => Ok(k),
                    _ if network => Err(crate::drivers::network_error("test", "offline".into())),
                    _ => Err("refused".to_string()),
                }
            })
        };
        assert_eq!((step(3, true), n.get()), (Ok(3), 3));
        assert_eq!((step(9, true), n.get()), (Err("offline".into()), 3));
        // tests beside this one may lose a connection too, so only the answer is certain here
        assert_eq!(step(9, false), Err("refused".into()));
    }

    #[test]
    fn authenticode_rules() {
        let info = |state, signer: &str| verify::SigInfo { state, signer: signer.into(), detail: String::new(), subject: String::new() };
        let unsigned = info(SigState::NotSigned, "");
        let foundation = info(SigState::Valid, "SignPath Foundation");
        // running copy unsigned (all releases so far): anything but a broken signature
        assert!(check_authenticode(&unsigned, Some(&unsigned)).is_ok());
        assert!(check_authenticode(&foundation, Some(&unsigned)).is_ok());
        assert!(check_authenticode(&info(SigState::Bad, "x"), Some(&unsigned)).is_err());
        // running copy signed: same publisher only
        assert!(check_authenticode(&foundation, Some(&foundation)).is_ok());
        assert!(check_authenticode(&unsigned, Some(&foundation)).is_err());
        assert!(check_authenticode(&info(SigState::Unknown, ""), Some(&foundation)).is_err());
        assert!(check_authenticode(&info(SigState::Valid, "Evil Ltd"), Some(&foundation)).is_err());
    }

    #[test]
    fn release_json() {
        let v = serde_json::json!({
            "tag_name": "v0.6.5",
            "html_url": "https://github.com/kyzh99610/rigwise/releases/tag/v0.6.5",
            "body": "<!-- 主开发：写改动 -->\r\n- 新功能\r\n",
            "assets": [
                { "name": "RigWise_0.6.5_x64-setup.exe", "size": 12, "digest": "sha256:ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
                  "browser_download_url": "https://github.com/kyzh99610/rigwise/releases/download/v0.6.5/RigWise_0.6.5_x64-setup.exe" },
                { "name": "RigWise_0.6.5_x64-setup.exe.minisig", "size": 1,
                  "browser_download_url": "https://evil.example/RigWise_0.6.5_x64-setup.exe.minisig" }
            ]
        });
        let r = parse_release(&v).unwrap();
        assert_eq!(r.version, "0.6.5");
        assert_eq!(r.notes, "- 新功能");
        let i = r.installer.unwrap();
        assert_eq!(i.sha256, "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789");
        assert_eq!(i.size, 12);
        assert!(r.signature.is_none(), "a file outside this account's releases is ignored");
        assert!(parse_release(&serde_json::json!({ "tag_name": "v0.6.5/../../x" })).is_err());
        assert!(github_host("https://release-assets.githubusercontent.com/x"));
        assert!(!github_host("https://github.com.evil.example/x"));
        assert!(!github_host("http://github.com/x"));
    }

    /// The program or its repository gets another name: a copy from before finds the new files, and
    /// nothing outside the account.
    #[test]
    fn renamed_release() {
        let base = "https://github.com/kyzh99610/newname/releases";
        let file = |name: &str| serde_json::json!({ "name": name, "size": 1, "browser_download_url": format!("{base}/download/v2.0.0/{name}") });
        let release = |files: &[&str]| serde_json::json!({ "tag_name": "v2.0.0", "html_url": format!("{base}/tag/v2.0.0"), "assets": files.iter().map(|f| file(f)).collect::<Vec<_>>() });
        let r = parse_release(&release(&["rigwise.pdb.zip", "NewName_2.0.0_x64-setup.exe", "NewName_2.0.0_x64-setup.exe.minisig"])).unwrap();
        assert_eq!(r.page, format!("{base}/tag/v2.0.0"));
        assert_eq!(r.installer.unwrap().name, "NewName_2.0.0_x64-setup.exe");
        assert_eq!(r.signature.unwrap().name, "NewName_2.0.0_x64-setup.exe.minisig");
        // with both names in one release, the one this copy knows
        let r = parse_release(&release(&["NewName_2.0.0_x64-setup.exe", "RigWise_2.0.0_x64-setup.exe"])).unwrap();
        assert_eq!(r.installer.unwrap().name, "RigWise_2.0.0_x64-setup.exe");
        for bad in ["_2.0.0_x64-setup.exe", "New Name_2.0.0_x64-setup.exe", "../New_2.0.0_x64-setup.exe", "NewName_2.0.1_x64-setup.exe", "NewName_2.0.0_arm64-setup.exe", "NewName_2.0.0_x64-setup.exe.exe"] {
            assert!(parse_release(&release(&[bad])).unwrap().installer.is_none(), "{bad}");
        }
        assert!(our_release("https://github.com/kyzh99610/newname/releases/download/v2.0.0/x.exe"));
        for bad in [
            "https://github.com/someone/rigwise/releases/download/v2.0.0/x.exe",
            "https://github.com/kyzh99610/../someone/x/releases/download/v2.0.0/x.exe",
            "https://github.com/kyzh99610/newname/raw/main/x.exe",
            "https://github.com.evil.example/kyzh99610/newname/releases/download/v2.0.0/x.exe",
            "https://github.com@evil.example/kyzh99610/newname/releases/download/v2.0.0/x.exe",
            "http://github.com/kyzh99610/newname/releases/download/v2.0.0/x.exe",
        ] {
            assert!(!our_release(bad), "{bad}");
        }
    }

    /// The release workflow must sign every tagged build with the key the app trusts, in a job that
    /// alone gets the secret, and attach the signature to the draft release.
    #[test]
    fn release_workflow_signs_updates() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let text = fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
        let wf = crate::yaml::Yaml::parse(&text).unwrap();
        let sign = &wf["jobs"]["sign"];
        assert_eq!(sign["environment"].text(), "release");
        assert_eq!(sign["if"].text(), "github.ref_type == 'tag'");
        let run: String = sign["steps"].items().iter().map(|s| s["run"].text()).collect();
        assert!(run.contains("app/scripts/sign-update.py sign") && run.contains("app/src-tauri/update-public-key.txt"));
        let needs: Vec<&str> = wf["jobs"]["draft-release"]["needs"].items().iter().map(|v| v.text()).collect();
        assert!(needs.contains(&"sign"));
        assert_eq!(text.matches("secrets.UPDATE_SIGNING_KEY").count(), 1, "only the sign job may read the key");
        assert!(root.join("app/scripts/sign-update.py").is_file());
        assert_eq!(fs::read_to_string(root.join("app/src-tauri/update-public-key.txt")).unwrap(), PUBLIC_KEY);
    }

    /// The installer is started while we hold it open without write or delete sharing; Windows must
    /// still let it run, and nobody else may change it meanwhile.
    #[test]
    fn locked_file_still_runs() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("rigwise-lock-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("whoami-copy.exe");
        fs::copy(format!("{}\\System32\\whoami.exe", util::windir()), &exe).unwrap();
        let f = fs::OpenOptions::new().read(true).share_mode(0x1).open(&exe).unwrap();
        assert!(fs::OpenOptions::new().write(true).open(&exe).is_err(), "writing must be refused while held");
        assert!(fs::remove_file(&exe).is_err(), "deleting must be refused while held");
        let out = std::process::Command::new(&exe).output().expect("must start while held");
        assert!(out.status.success());
        drop(f);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Ask GitHub for the latest release (read-only). cargo test --lib live_update -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_update_feed() {
        match latest_release() {
            Ok(r) => println!(
                "latest {} newer than {}: {} installer: {} signature: {}\nnotes: {}",
                r.version,
                env!("CARGO_PKG_VERSION"),
                newer(&r.version, env!("CARGO_PKG_VERSION")),
                r.installer.as_ref().map(|a| format!("{} bytes, sha256 {}", a.size, a.sha256)).unwrap_or("-".into()),
                r.signature.is_some(),
                r.notes.chars().take(200).collect::<String>()
            ),
            Err(e) => panic!("{e}"),
        }
    }

    /// The newest release's installer, downloaded the way a check does it, and deleted again.
    #[test]
    #[ignore]
    fn live_update_download() {
        let r = latest_release().unwrap();
        let (a, file) = (r.installer.unwrap(), std::env::temp_dir().join(format!("rigwise-update-{}", std::process::id())));
        let got = download(None, &a, &file, &r.version);
        let sha = verify::sha256_file(&file).unwrap_or_default();
        let _ = fs::remove_file(&file);
        println!("{}: {got:?}, {} bytes, SHA-256 {sha}, last said: {}", r.version, a.size, status().message);
        assert!(got.is_ok() && sha.eq_ignore_ascii_case(&a.sha256));
    }

    /// A check that fails on the way (offline, or the download of a still newer version) leaves the
    /// version already downloaded installable, with its own notes; once its file is gone it can't.
    #[test]
    fn failed_check_keeps_ready() {
        let _one = ONE_READY.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("rigwise-ready-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("RigWise_9.8.5_x64-setup.exe");
        fs::write(&path, TEST_FILE).unwrap();
        *READY.lock().unwrap() =
            Some(Ready { version: "9.8.5".into(), path: path.clone(), sig: TEST_SIG.into(), sha256: String::new(), notes: "notes 9.8.5".into(), unscanned: String::new() });
        set(None, |s| {
            s.phase = "downloading".into();
            s.version = "9.8.7".into();
            s.notes = "notes 9.8.7".into();
            s.percent = 40.0;
        });
        assert!(back_to_ready(None));
        let s = status();
        assert_eq!((s.phase.as_str(), s.version.as_str(), s.notes.as_str(), s.percent), ("ready", "9.8.5", "notes 9.8.5", 100.0));
        assert_eq!(ready_file(), Some("RigWise_9.8.5_x64-setup.exe".to_string()));
        fs::remove_file(&path).unwrap();
        assert!(!back_to_ready(None));
        *READY.lock().unwrap() = None;
        let _ = fs::remove_dir(&dir);
    }

    /// `cargo test --lib live_newer_than -- --ignored --nocapture`: what 重启并更新 finds on GitHub
    /// before it installs, with an old and with the newest version downloaded (two API requests).
    #[test]
    #[ignore]
    fn live_newer_than() {
        let latest = latest_release().unwrap().version;
        assert_eq!(newer_than("0.0.1", Duration::from_secs(8)).unwrap(), Some(latest.clone()));
        assert_eq!(newer_than(&latest, Duration::from_secs(8)).unwrap(), None);
        println!("latest {latest}: offered over 0.0.1, nothing over itself");
    }
}
