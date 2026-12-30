//! AMD's chipset driver package from amd.com, for DIY boards with an AMD desktop chipset
//! (the maintainer's one-click vendor driver rule, 2026-12-17). The chipset's page
//! (amd.com/en/support/downloads/drivers.html/chipsets/<socket>/<chipset>.html, `guide::amd_chipset_page`)
//! is plain HTML: per Windows version an "AMD Chipset Drivers" entry with Revision Number, File
//! Size, Release Date and the link drivers.amd.com/drivers/amd_chipset_software_<version>.exe.
//! AMD publishes no checksum, and its download server sends a request without www.amd.com as
//! Referer to an "incomplete download" page. The installer must be signed "Advanced Micro Devices"
//! (the certificate's name, no "Inc.") and pass Defender, after a restore point; it runs with its
//! own window like Intel's (`util::run_and_wait`), and the installed "AMD Chipset Software"
//! version must then be the new one. Never AMD Software's own update check (plain HTTP).
//! Laptops and brand PCs get no offer: their maker's package is the one tested with them.
//!
//! AMD's graphics driver (AMD Software: Adrenalin Edition) comes from the GPU's own page the same
//! way: a Radeon RX card's page (…/graphics/radeon-rx/radeon-rx-9000-series/amd-radeon-rx-9070-xt.html)
//! or, for integrated Radeon graphics, the processor's (…/processors/ryzen/ryzen-7000-series/
//! amd-ryzen-9-7945hx.html), whose title must name that model. Per Windows version it has an
//! "AMD Software: Adrenalin Edition" entry ("Adrenalin 26.12.1 WHQL (Recommended)", File Size in
//! MiB, Release Date) and the link drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-
//! <version>-<build>.exe, where the build depends on the GPU (2026-12-17: "win11-a" for RDNA 1/2
//! such as the 610M and RX 6800 XT, "win11-b" for RDNA 3/4 such as the 780M and RX 9070 XT,
//! "win11-dec-vega-polaris" for the 3400G's Vega). It is compared with the display driver key's
//! RadeonSoftwareVersion and date, and offered only when every AMD GPU of the PC uses the same file
//! (AMD's "combined build" for paired products is only linked from its release notes). AMD's
//! installer unpacks into %SystemDrive%\AMD unless told otherwise, so that folder is made
//! admin-only first, as NVIDIA's.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};
use winreg::RegKey;

use crate::apps::{InstalledApp, ItemResult};
use crate::guide::RawDevice;
use crate::progress::Reporter;
use crate::settings::Settings;
use crate::system;
use crate::util::{self, log, sub_dir};
use crate::trust::Stop;
use crate::verify::{self, SigState};

/// The item id of the chipset package in install progress and results.
pub const ITEM: &str = "amd:chipset";
/// The certificate name on AMD's installers (chipset software and Adrenalin, 2026-12).
const SIGNER: &str = "Advanced Micro Devices";
const REFERER: &str = "https://www.amd.com/";
const PAGE_HOURS: u64 = 6;
const MAX_PAGE: usize = 4 << 20;
const LINGER: Duration = Duration::from_secs(10 * 60);
const MAX_WAIT: Duration = Duration::from_secs(2 * 3600);

/// A newer AMD package than the one installed: the chipset software or the graphics driver.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Offer {
    /// `ITEM` or `GFX_ITEM`
    pub id: String,
    /// "chipset" or "adrenalin"
    pub kind: String,
    /// "X870E" (chipset only)
    pub chipset: String,
    /// the AMD graphics the driver is for (Adrenalin only)
    pub devices: Vec<String>,
    /// installed version ("" = none): AMD Chipset Software, or the GPU's RadeonSoftwareVersion
    pub current: String,
    pub version: String,
    /// "2026-12-03" ("" = not on the page)
    pub date: String,
    /// the size AMD's page gives, MiB (0 = not shown)
    pub size_mb: u64,
    /// AMD's page for the chipset or the GPU
    pub page: String,
    pub can_install: bool,
    #[serde(skip)]
    pub file_url: String,
    /// the GPUs' PnP instance ids (Adrenalin only)
    #[serde(skip)]
    pub instances: Vec<String>,
}

const KIND_CHIPSET: &str = "chipset";
const KIND_GFX: &str = "adrenalin";

/// The chipset page compared with this PC.
#[derive(Debug, Default)]
pub struct Check {
    pub chipset: String,
    /// the page's version ("" = could not be read)
    pub latest: String,
    pub offer: Option<Offer>,
    /// why the page could not be read ("" = it was)
    pub error: String,
}

/// AMD desktop PCs whose board names an AMD chipset: the page's package against the installed one.
pub fn check(board_product: &str, cpu: &str, devs: &[RawDevice], apps: &[InstalledApp]) -> Option<Check> {
    let pretend = pretend();
    let amd = cpu.to_ascii_uppercase().contains("AMD") && devs.iter().any(|d| d.dev_id.starts_with("PCI\\VEN_1022"));
    if !amd && pretend.is_none() {
        return None;
    }
    let (name, socket) = crate::guide::amd_chipset_of(pretend.as_deref().unwrap_or(board_product))?;
    let page = crate::guide::amd_chipset_page(name, socket);
    let current = newest_entry(apps);
    let mut c = Check { chipset: name.into(), ..Default::default() };
    match page_info(&page) {
        Ok(p) => {
            log(&format!("AMD chipset page {name}: {} ({}), installed {current:?}", p.version, p.date));
            c.latest = p.version.clone();
            if crate::intelcat::newer(&p.version, &current, "") {
                c.offer = Some(Offer {
                    id: ITEM.into(),
                    kind: KIND_CHIPSET.into(),
                    chipset: name.into(),
                    current,
                    can_install: installable(&p.url, &p.version),
                    version: p.version,
                    date: p.date,
                    page,
                    file_url: p.url,
                    ..Default::default()
                });
            }
        }
        Err(e) => {
            log(&format!("AMD chipset page {name}: {e}"));
            c.error = e;
        }
    }
    Some(c)
}

/// Debug builds only: `RIGWISE_AMD_PRETEND=X870E` treats this PC as an AMD desktop with that
/// chipset (and no AMD Chipset Software), so the AMD card's row and button can be looked at on
/// an Intel PC.
fn pretend() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("RIGWISE_AMD_PRETEND").ok().filter(|v| !v.is_empty())
}

#[derive(Clone, Debug, PartialEq)]
struct PageInfo {
    version: String,
    date: String,
    url: String,
}

/// AMD's pages as read, for `PAGE_HOURS` (a rescan asks again only after that).
static PAGES: Mutex<Vec<(String, Instant, String)>> = Mutex::new(Vec::new());

fn cached_page(page: &str) -> Result<String, String> {
    if let Ok(c) = PAGES.lock() {
        if let Some((_, _, p)) = c.iter().find(|(u, t, _)| u == page && t.elapsed() < Duration::from_secs(PAGE_HOURS * 3600)) {
            return Ok(p.clone());
        }
    }
    let html = fetch(page)?;
    if let Ok(mut c) = PAGES.lock() {
        c.retain(|(u, t, _)| u != page && t.elapsed() < Duration::from_secs(PAGE_HOURS * 3600));
        c.push((page.to_string(), Instant::now(), html.clone()));
    }
    Ok(html)
}

fn page_info(page: &str) -> Result<PageInfo, String> {
    parse_chipset_page(&cached_page(page)?).ok_or_else(|| tr!("AMD 官网的芯片组驱动页面格式变了，读不出版本"))
}

fn is_amd_url(url: &str) -> bool {
    crate::drivers::https_host_in(url, &["amd.com"])
}

fn fetch(page: &str) -> Result<String, String> {
    use std::io::Read;
    if !is_amd_url(page) {
        return Err(tr!("下载地址（{host}）不是官方网站，已拒绝", host = crate::drivers::url_host(page)));
    }
    let r = crate::drivers::http()?.get(page).timeout(Duration::from_secs(30)).send().map_err(crate::drivers::web_error)?;
    if !is_amd_url(r.url().as_str()) {
        return Err(tr!("下载地址被跳转到了非官方网站（{host}），已停止下载", host = crate::drivers::url_host(r.url().as_str())));
    }
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    let mut body = Vec::new();
    r.take(MAX_PAGE as u64 + 1).read_to_end(&mut body).map_err(crate::drivers::read_error)?;
    if body.len() > MAX_PAGE {
        return Err(tr!("AMD 官网的驱动页面格式变了，读不出版本"));
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

const LINK: &str = "https://drivers.amd.com/drivers/amd_chipset_software_";

/// The newest chipset package the page links to, if the page also names it as a Revision Number
/// (both must agree, or the page changed and nothing is offered). Its release date when shown.
fn parse_chipset_page(html: &str) -> Option<PageInfo> {
    let mut best: Option<String> = None;
    let mut rest = html;
    while let Some(i) = rest.find(LINK) {
        let tail = &rest[i + LINK.len()..];
        if let Some(v) = link_version(tail) {
            if is_version(v) && best.as_ref().is_none_or(|b| crate::intelcat::newer(v, b, "")) {
                best = Some(v.to_string());
            }
        }
        rest = tail;
    }
    let version = best?;
    let text = plain_text(html);
    let at = text.find(&format!("Revision Number {version} "))?; // i18n-ignore (AMD's page)
    // by characters: a byte offset could land inside a multi-byte character of the page's text
    let after: String = text[at..].chars().take(200).collect();
    let date = after
        .find("Release Date ") // i18n-ignore (AMD's page)
        .map(|i| after[i + 13..].chars().take(10).collect::<String>())
        .filter(|d| d.len() == 10 && d.chars().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() }))
        .unwrap_or_default();
    let url = format!("{LINK}{version}.exe");
    Some(PageInfo { version, date, url })
}

/// The version in a link's file name: "8.11.26.148" of `8.11.26.148.exe">`; None for anything
/// but digits and dots before ".exe".
fn link_version(tail: &str) -> Option<&str> {
    let i = tail.find(".exe")?;
    let v = &tail[..i];
    (i <= 32 && v.chars().all(|c| c.is_ascii_digit() || c == '.')).then_some(v)
}

/// "8.11.26.148": four dot-separated numbers.
fn is_version(v: &str) -> bool {
    let p: Vec<&str> = v.split('.').collect();
    p.len() == 4 && p.iter().all(|x| !x.is_empty() && x.len() <= 6 && x.chars().all(|c| c.is_ascii_digit()))
}

/// Tags removed, whitespace collapsed.
fn plain_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 3);
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The package RigWise downloads: exactly AMD's chipset file name for that version on drivers.amd.com.
fn installable(url: &str, version: &str) -> bool {
    is_version(version) && is_amd_url(url) && url == format!("{LINK}{version}.exe")
}

/// The version of the installed AMD Chipset Software, the highest when an old entry was left behind
/// beside the new one, as `installed_version` reads it: the first one was offered an update that the
/// install then found done.
pub(crate) fn newest_entry(apps: &[InstalledApp]) -> String {
    apps.iter()
        .filter(|a| a.name.to_ascii_lowercase().starts_with("amd chipset software") && !a.version.is_empty())
        .max_by(|a, b| crate::catdrv::ver_cmp(&a.version, &b.version))
        .map(|a| a.version.clone())
        .unwrap_or_default()
}

/// The installed AMD Chipset Software version, straight from the uninstall entries (cheap enough
/// to ask every few seconds while AMD's installer runs): the highest, in case an old entry was
/// left behind beside the new one.
fn installed_version() -> String {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut best = String::new();
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        let Ok(root) = hk.open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", KEY_READ | view) else { continue };
        for name in util::sub_keys(&root) {
            let Ok(k) = root.open_subkey(&name) else { continue };
            let display: String = k.get_value("DisplayName").unwrap_or_default();
            if display.to_ascii_lowercase().starts_with("amd chipset software") {
                let v: String = k.get_value("DisplayVersion").unwrap_or_default();
                if !v.is_empty() && (best.is_empty() || crate::catdrv::ver_cmp(&v, &best) == std::cmp::Ordering::Greater) {
                    best = v;
                }
            }
        }
    }
    best
}

/// The package's name with its version, for results and the log: "AMD Chipset Software 8.11.26.148",
/// "AMD Software: Adrenalin Edition 26.12.1".
pub fn package_name(o: &Offer) -> String {
    if o.kind == KIND_GFX {
        format!("{GFX_PRODUCT} {}", o.version)
    } else {
        format!("AMD Chipset Software {}", o.version) // i18n-ignore (product name)
    }
}

fn result_for(o: &Offer) -> ItemResult {
    ItemResult {
        id: if o.kind == KIND_GFX { GFX_ITEM.into() } else { ITEM.into() },
        name: package_name(o),
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![],
        ..Default::default()
    }
}

fn is_in(o: &Offer) -> bool {
    let v = installed_version();
    !v.is_empty() && !crate::intelcat::newer(&o.version, &v, "")
}

/// Installed already (an earlier click, AMD Software): nothing to download.
pub fn already_installed(o: &Offer) -> Option<ItemResult> {
    let done = if o.kind == KIND_GFX { gfx_all_in(o) } else { is_in(o) };
    done.then(|| {
        let mut r = result_for(o);
        r.ok = true;
        r.verified = true;
        r.message = tr!("已经装好了，设备已经在用这个版本");
        r
    })
}

/// A package that only has to be run: downloaded and checked.
pub struct Ready {
    o: Offer,
    /// its result so far: the checks it passed
    r: ItemResult,
    dir: PathBuf,
    file: PathBuf,
}

/// The result of a package that didn't go in; `dir` (its download) is deleted.
fn failed(mut r: ItemResult, why: impl Into<Stop>, dir: Option<&Path>, rep: &Reporter) -> ItemResult {
    let msg = match why.into() {
        Stop::No(m) => m,
        // held for the user's answer: the file stays, so that it isn't downloaded twice
        held => {
            let item = r.id.clone();
            held.put(&mut r, &item, rep);
            return r;
        }
    };
    if let Some(d) = dir {
        let _ = std::fs::remove_dir_all(d);
    }
    r.message = tr!("{msg}。可以改用 AMD Software，或者点“官方页面”从 AMD 下载", msg);
    rep.send(&r.id, "error", &r.message);
    r
}

/// Download and check AMD's package (chipset software or graphics driver), for `install`. Changes
/// nothing on the system. Err = refused or failed, with the reason.
pub fn get_ready(o: &Offer, s: &Settings, rep: &Reporter) -> Result<Ready, ItemResult> {
    let mut r = result_for(o);
    let gfx = o.kind == KIND_GFX;
    let name = o.file_url.rsplit('/').next().unwrap_or_default();
    let fits = if gfx { installable_gfx(&o.file_url, &o.version) && !o.instances.is_empty() && !name.is_empty() } else { installable(&o.file_url, &o.version) };
    if !o.can_install || !fits {
        return Err(failed(r, tr!("这个安装包机灵不能直接安装"), None, rep));
    }
    // the elevated app runs this file: only from the admin-only downloads folder
    if util::private_dir().is_none() {
        return Err(failed(r, tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序"), None, rep));
    }
    // safe in a path: the chipset version was checked to be four numbers, the graphics version and
    // file name to be digits, dots, lower-case letters and dashes
    let dir = sub_dir("downloads").join(format!("{}_{}", if gfx { "amd_adrenalin" } else { "amd_chipset" }, o.version));
    let _ = std::fs::create_dir_all(&dir);
    let file = if gfx { dir.join(name) } else { dir.join(format!("amd_chipset_software_{}.exe", o.version)) };
    let done = if gfx { prepare_gfx(o, &file, s.defender_scan, rep, &mut r.checks) } else { prepare(o, &file, s.defender_scan, rep, &mut r.checks) };
    if let Err(e) = done {
        return Err(failed(r, e, Some(&dir), rep));
    }
    rep.send(&r.id, "ready", &crate::drivers::ready_message());
    Ok(Ready { o: o.clone(), r, dir, file })
}

/// Run the package `get_ready` left.
pub fn install(ready: Ready, s: &Settings, rep: &Reporter) -> ItemResult {
    if ready.o.kind == KIND_GFX {
        return install_gfx(ready, s, rep);
    }
    let Ready { o, mut r, dir, file } = ready;
    let o = &o;
    let item = ITEM;
    let fail = |r: ItemResult, msg: String, dir: Option<&Path>| failed(r, msg, dir, rep);
    // The package unpacks into C:\AMD\Chipset_Software as well and runs AMD_Chipset_Drivers.exe
    // from there elevated, so a normal-rights program could swap it in between: made admin-only
    // first, as for Adrenalin. On the 9950X / X870E APEX (2026-12-19) C:\AMD gave Authenticated
    // Users Modify (inherited from C:\) while 8.11.26.148 ran from it.
    let unpack = unpack_dir();
    if let Err(e) = util::secure_scratch(&unpack) {
        return fail(r, tr!("没能把 AMD 的解压文件夹 {dir} 设成只有管理员能改，为了安全没有安装：{e}", dir = unpack.display(), e), Some(&dir));
    }
    r.checks.push(tr!("✔ AMD 的解压文件夹 {dir} 已设成只有管理员能改", dir = unpack.display()));

    let before = installed_version();
    // devices already waiting for a restart say nothing about this install
    let waiting_before: Vec<String> = system::devices_waiting_for_restart().into_iter().map(|(id, _)| id).collect();
    rep.send(item, "install", &tr!("AMD 的安装程序已经打开：请在它的窗口里按提示点完。机灵会等它结束，再确认装上了新版本"));
    log(&format!("AMD chipset install: {} -> {}", before, o.version));
    // the uninstall entries are read every few seconds, not every second
    let tick = std::cell::Cell::new(0u32);
    let done = || {
        tick.set(tick.get() + 1);
        tick.get() % 5 == 0 && is_in(o)
    };
    let lingering = || rep.send(item, "install", &tr!("新版本已经装上，正在等 AMD 的安装程序关闭…"));
    let waited = match util::run_and_wait(&file, &[], done, lingering, LINGER, MAX_WAIT) {
        Ok(w) => w,
        Err(e) => return fail(r, e, Some(&dir)),
    };
    if waited.ended && !is_in(o) {
        for _ in 0..10 {
            std::thread::sleep(Duration::from_secs(2));
            if is_in(o) {
                break;
            }
        }
    }
    let code = waited.code;
    log(&format!("AMD chipset install: exit {code:?}, ended {}, timed out {}", waited.ended, waited.timed_out));
    r.reboot = matches!(code, Some(3010) | Some(1641));
    let now = installed_version();
    if is_in(o) {
        r.ok = true;
        r.verified = true;
        r.checks.push(tr!("✔ 已确认：现在装的是 AMD Chipset Software {v}", v = now));
        r.message = tr!("已更新到 {v}", v = o.version);
    } else if waited.timed_out {
        r.message = tr!("AMD 的安装程序 2 小时还没结束，机灵不再等它；装完后重新扫描就能看到结果");
    } else if matches!(code, Some(3010) | Some(1641)) {
        // the installer says a restart finishes it
        r.ok = true;
        r.reboot = true;
        r.checks.push(tr!("ℹ 现在读到的版本是 {now}，重启后再确认", now));
        r.message = tr!("安装程序已完成，重启电脑后生效");
    } else if code == Some(0) {
        // exit 0 alone proves nothing (cancelled on its last page, nothing to do): not confirmed
        r.checks.push(tr!("⚠ 现在读到的版本还是 {now}", now));
        r.message = tr!("安装程序结束了，但 Windows 的应用列表里还是原来的版本，没能确认装上了新版本。重新扫描看看；还是旧版本的话，改用 AMD Software");
    } else if matches!(code, Some(1602) | Some(1223)) {
        r.message = tr!("安装被取消了");
    } else {
        let msg = match code {
            Some(c) => tr!("安装没有完成（AMD 安装程序返回 {c}）", c),
            None => tr!("AMD 安装程序异常退出"),
        };
        return fail(r, msg, waited.ended.then_some(dir.as_path()));
    }
    // AMD's MSI schedules no restart (ScheduleReboot skipped, MSI result 0, AMD's window then exited
    // 2), yet drivers it puts on may only take effect after one: 8.11.26.148 left the PSP 5.53.0.0 and
    // I²C 1.2.0.134 drivers waiting on the 9950X / X870E APEX (2026-12-19), and the result said nothing.
    if r.ok && !r.reboot {
        let mut waiting: Vec<String> =
            system::devices_waiting_for_restart().into_iter().filter(|(id, _)| !waiting_before.contains(id)).map(|(_, name)| name).collect();
        waiting.sort();
        waiting.dedup();
        if !waiting.is_empty() {
            r.reboot = true;
            r.checks.push(tr!("ℹ 这些设备要重启电脑后才用上新驱动：{devices}", devices = waiting.join(", ")));
            r.message = tr!("已更新到 {v}，重启电脑后新驱动才生效", v = o.version);
        }
    }
    log(&format!("AMD chipset install: restart {}", r.reboot));
    if s.delete_installers && waited.ended {
        let _ = std::fs::remove_dir_all(&dir);
        r.checks.push(tr!("✔ 安装包已删除"));
    }
    if r.ok && r.reboot {
        system::mark_reboot_needed(&tr!("AMD 芯片组驱动更新"));
    }
    rep.send(item, if r.ok { "done" } else { "error" }, &r.message);
    r
}

/// Download the package to `file` and check it: complete, signed by AMD, Defender.
fn prepare(o: &Offer, file: &std::path::Path, defender: bool, rep: &Reporter, checks: &mut Vec<String>) -> Result<(), Stop> {
    let item = ITEM;
    rep.send(item, "download", &tr!("正在从 AMD 官网下载 AMD Chipset Software {v}…", v = o.version));
    if !crate::trust::kept(file, item) {
        crate::drivers::patiently(item, rep, || crate::drivers::download_checked_ref(&o.file_url, file, item, rep, is_amd_url, REFERER))?;
    }
    checks.push(tr!("✔ 从 AMD 官方服务器下载：{host}", host = crate::drivers::url_host(&o.file_url)));
    check_signed(file, defender, item, rep, checks)
}

/// AMD's signature (the exact certificate name) and, when `defender`, a Defender scan.
fn check_signed(file: &Path, defender: bool, item: &str, rep: &Reporter, checks: &mut Vec<String>) -> Result<(), Stop> {
    rep.send(item, "verify", &tr!("正在检查数字签名和病毒扫描…"));
    let sig = verify::authenticode(file);
    if sig.state != SigState::Valid || sig.signer != SIGNER {
        return Err(tr!("签名检查没通过（{signer} {detail}），已拒绝安装", signer = sig.signer, detail = sig.detail).into());
    }
    checks.push(tr!("✔ 数字签名有效：{signer}", signer = sig.signer));
    if defender {
        rep.send(item, "verify", &tr!("正在用 Microsoft Defender 扫描…"));
        checks.push(crate::trust::scanned(file, item, "")?);
    }
    Ok(())
}

// ------------------------------------------------------------------ graphics driver (Adrenalin)

/// The item id of the graphics driver package in install progress and results.
pub const GFX_ITEM: &str = "amd:adrenalin";
const GFX_PRODUCT: &str = "AMD Software: Adrenalin Edition";
const GFX_LINK: &str = "https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-";
const SUPPORT: &str = "https://www.amd.com/en/support/downloads/drivers.html/";

/// One AMD GPU compared with its page on amd.com.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct GfxGpu {
    /// as the driver page shows it ("AMD Radeon(TM) 610M", identical cards numbered)
    pub name: String,
    pub pnp: String,
    /// the display driver key's RadeonSoftwareVersion ("26.8.1"; "" = none)
    pub current: String,
    /// the running driver's date ("2026-08-17")
    pub driver_date: String,
    /// AMD's page for it ("" = RigWise doesn't know which)
    pub page: String,
    /// the page's newest WHQL Adrenalin version ("" = not read)
    pub latest: String,
    pub date: String,
    pub size_mb: u64,
    pub file_url: String,
    /// the page's version is newer than the running one, by version and date
    pub newer: bool,
    /// the two versions can't be told apart by age (`gfx_newer`): neither "newer" nor "current"
    pub unsure: bool,
    /// why the page could not be read ("" = it was)
    pub error: String,
}

/// This PC's AMD GPUs compared with amd.com.
#[derive(Debug, Default)]
pub struct GfxCheck {
    pub gpus: Vec<GfxGpu>,
    pub offer: Option<Offer>,
    /// why a newer driver gets no install button ("" = it gets one, or there is none)
    pub note: String,
}

/// Each AMD GPU's page against the driver it runs; `win11` picks the page's Windows 11 entry.
pub fn check_gfx(gpus: &[system::Gpu], cpu: &str, win11: bool) -> Option<GfxCheck> {
    let amd: Vec<&system::Gpu> = gpus.iter().filter(|g| g.vendor == "amd").collect();
    if amd.is_empty() {
        return None;
    }
    let mut c = GfxCheck::default();
    for g in amd {
        let (_, current) = system::amd_software(&g.pnp);
        let mut x = GfxGpu { name: g.name.clone(), pnp: g.pnp.clone(), current, driver_date: g.driver_date.clone(), ..Default::default() };
        match gfx_page(&g.name, cpu) {
            Ok((page, model)) => {
                x.page = page.clone();
                match cached_page(&page).and_then(|html| read_gfx_page(&html, &model, win11)) {
                    Ok(p) => {
                        let newer = gfx_newer(&p.version, &p.date, &x.current, &x.driver_date);
                        (x.newer, x.unsure) = (newer == Some(true), newer.is_none() && !x.current.is_empty());
                        (x.latest, x.date, x.size_mb, x.file_url) = (p.version, p.date, p.size_mb, p.url);
                    }
                    Err(e) => x.error = e,
                }
            }
            Err(e) => x.error = e,
        }
        log(&format!("AMD graphics {}: runs {:?} ({}), page {:?}: {:?} ({}) {} newer {} {}", x.name, x.current, x.driver_date, x.page, x.latest, x.date, x.file_url, x.newer, x.error));
        c.gpus.push(x);
    }
    (c.offer, c.note) = gfx_offer(&c.gpus);
    Some(c)
}

/// One installer for every AMD GPU of the PC, or no button: AMD's builds differ by GPU generation,
/// and one GPU's build may not carry another's driver.
fn gfx_offer(gpus: &[GfxGpu]) -> (Option<Offer>, String) {
    let Some(first) = gpus.iter().find(|x| x.newer) else { return (None, String::new()) };
    if gpus.iter().any(|x| x.file_url.is_empty()) {
        return (None, tr!("这台电脑上还有一块 AMD 显卡机灵没能比对，为了不弄坏它的驱动，不提供一键安装：请用 AMD Software 或者从 AMD 官网下载"));
    }
    if gpus.iter().any(|x| x.file_url != first.file_url) {
        return (None, tr!("这台电脑上的几块 AMD 显卡要用不同的 Adrenalin 安装包；AMD 说这种组合要用它发布说明里链接的合并版，请从 AMD 官网下载"));
    }
    let offer = Offer {
        id: GFX_ITEM.into(),
        kind: KIND_GFX.into(),
        devices: gpus.iter().map(|x| x.name.clone()).collect(),
        current: first.current.clone(),
        version: first.latest.clone(),
        date: first.date.clone(),
        size_mb: first.size_mb,
        page: first.page.clone(),
        can_install: installable_gfx(&first.file_url, &first.latest),
        file_url: first.file_url.clone(),
        instances: gpus.iter().map(|x| x.pnp.clone()).collect(),
        ..Default::default()
    };
    (Some(offer), String::new())
}

/// The page's version is newer than the running one, and AMD released it after the running
/// driver's date: a version number alone never makes an offer (never an older driver). None when
/// that can't be told: a version of another form (AMD's preview driver 23.30.13.01 of 2023 was
/// called "already the newest"), or a higher number without a later date.
fn gfx_newer(latest: &str, date: &str, current: &str, driver_date: &str) -> Option<bool> {
    if !is_gfx_version(current) || !is_gfx_version(latest) {
        return None;
    }
    if !crate::intelcat::newer(latest, current, "") {
        return Some(false);
    }
    (is_date(date) && (!is_date(driver_date) || date > driver_date)).then_some(true)
}

/// "26.12.1": three dot-separated numbers.
fn is_gfx_version(v: &str) -> bool {
    let p: Vec<&str> = v.split('.').collect();
    p.len() == 3 && p.iter().all(|x| !x.is_empty() && x.len() <= 4 && x.chars().all(|c| c.is_ascii_digit()))
}

/// "2026-12-16"
fn is_date(d: &str) -> bool {
    d.len() == 10 && d.chars().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() })
}

/// Lower case, trademark signs and twin numbers (" #2") dropped, split into words.
fn words(s: &str) -> Vec<String> {
    let mut s = s.to_lowercase().replace(['™', '®', ','], " ");
    for mark in ["(tm)", "(r)", "&trade;", "&reg;", "&#8482;", "&#174;"] {
        s = s.replace(mark, " ");
    }
    s.split_whitespace().filter(|w| !w.starts_with('#')).map(String::from).collect()
}

/// Windows' names for integrated Radeon graphics: "AMD Radeon(TM) Graphics", "AMD Radeon 780M
/// Graphics", "AMD Radeon(TM) Vega 8 Graphics", "AMD Radeon(TM) 610M", "AMD Radeon 8060S".
fn integrated_name(w: &[String]) -> bool {
    let numbered = |x: &String| {
        let d = x.chars().take_while(|c| c.is_ascii_digit()).count();
        (3..=4).contains(&d) && x.len() == d + 1 && (x.ends_with('m') || x.ends_with('s'))
    };
    w.last().is_some_and(|x| x == "graphics") || w.windows(2).any(|p| p[0] == "radeon" && numbered(&p[1]))
}

/// AMD's driver page for a GPU, and the model its title must name: a Radeon RX card's own page,
/// integrated Radeon graphics the processor's. Err = RigWise doesn't know which page it is.
fn gfx_page(gpu: &str, cpu: &str) -> Result<(String, String), String> {
    let g = words(gpu);
    if g.windows(2).any(|w| w[0] == "radeon" && w[1] == "pro") {
        return Err(tr!("Radeon PRO 专业显卡用 AMD 的专业版驱动，机灵不比对"));
    }
    let unknown = || tr!("机灵还不知道 AMD 官网上哪一页是这块显卡的驱动页");
    let alnum = |w: &String| w.chars().all(|c| c.is_ascii_alphanumeric());
    // cards: "AMD Radeon RX 9070 XT", "AMD Radeon RX 6800M", "AMD Radeon RX 7600M XT" (RX 5000 and later)
    if let Some(i) = g.windows(2).position(|w| w[0] == "rx" && w[1].starts_with(|c: char| c.is_ascii_digit())) {
        let model = &g[i + 1..];
        let m = &model[0];
        let digits = m.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits != 4 || !matches!(m.as_bytes()[0], b'5'..=b'9') || !model.iter().all(alnum) {
            return Err(unknown());
        }
        let page = format!("{SUPPORT}graphics/radeon-rx/radeon-rx-{}000-series/amd-radeon-rx-{}.html", &m[..1], model.join("-"));
        return Ok((page, format!("radeon rx {}", model.join(" "))));
    }
    let c = words(cpu);
    let Some(i) = c.iter().position(|w| w == "ryzen") else { return Err(unknown()) };
    if !integrated_name(&g) || !c.iter().any(|w| w == "amd") {
        return Err(unknown());
    }
    let rest = &c[i + 1..];
    let tier = |w: Option<&String>| w.filter(|w| matches!(w.as_str(), "3" | "5" | "7" | "9")).cloned().ok_or_else(unknown);
    // "AMD Ryzen AI 9 HX 370 w/ Radeon 890M", "AMD Ryzen AI 7 350 w/ Radeon 860M"
    if rest.first().is_some_and(|w| w == "ai") {
        let t = tier(rest.get(1))?;
        let hx = rest.get(2).is_some_and(|w| w == "hx");
        let m = rest.get(if hx { 3 } else { 2 }).filter(|m| m.len() == 3 && m.chars().all(|c| c.is_ascii_digit())).ok_or_else(unknown)?;
        let name = if hx { format!("ai-{t}-hx-{m}") } else { format!("ai-{t}-{m}") };
        let page = format!("{SUPPORT}processors/ryzen/ryzen-ai-{}00-series/amd-ryzen-{name}.html", &m[..1]);
        return Ok((page, format!("ryzen {}", name.replace('-', " "))));
    }
    // "AMD Ryzen 9 7945HX with Radeon Graphics", "AMD Ryzen 7 8700G w/ Radeon 780M Graphics"
    let t = tier(rest.first())?;
    let m = rest.get(1).filter(|m| (4..=8).contains(&m.len()) && m[..4].chars().all(|c| c.is_ascii_digit()) && alnum(m)).ok_or_else(unknown)?;
    let page = format!("{SUPPORT}processors/ryzen/ryzen-{}000-series/amd-ryzen-{t}-{m}.html", &m[..1]);
    Ok((page, format!("ryzen {t} {m}")))
}

#[derive(Clone, Debug, PartialEq)]
struct GfxInfo {
    version: String,
    date: String,
    size_mb: u64,
    url: String,
}

/// The page must be the one for `model` ("ryzen 9 7945hx": its title "AMD Ryzen™ 9 7945HX Drivers
/// and Downloads | Latest Version"); then its newest WHQL Adrenalin for this Windows.
fn read_gfx_page(html: &str, model: &str, win11: bool) -> Result<GfxInfo, String> {
    let title = html.find("<title>").and_then(|i| html[i + 7..].find("</title>").map(|j| &html[i + 7..i + 7 + j])).unwrap_or("");
    if !words(title).join(" ").contains(&format!("{model} drivers")) {
        return Err(tr!("AMD 官网的这一页和这块显卡对不上，没有比对"));
    }
    parse_gfx_page(html, win11).ok_or_else(|| tr!("AMD 官网的驱动页面格式变了，读不出版本"))
}

/// The newest "AMD Software: Adrenalin Edition" entry marked WHQL in the page's Windows 11 (or 10)
/// part, with the one installer link of that version there; its size (MiB) and release date.
fn parse_gfx_page(html: &str, win11: bool) -> Option<GfxInfo> {
    let head = if win11 { "Windows 11 - 64-Bit Edition" } else { "Windows 10 - 64-Bit Edition" }; // i18n-ignore (AMD's page)
    let body = &html[html.find(head)? + head.len()..];
    // up to the next Windows version's part (or the specifications, which name them too)
    let section = &body[..body.find("- 64-Bit Edition").unwrap_or(body.len())]; // i18n-ignore (AMD's page)
    let text = plain_text(section);
    const ENTRY: &str = "AMD Software: Adrenalin Edition Revision Number Adrenalin "; // i18n-ignore (AMD's page)
    let mut best: Option<GfxInfo> = None;
    let mut rest = text.as_str();
    while let Some(i) = rest.find(ENTRY) {
        let tail = &rest[i + ENTRY.len()..];
        rest = tail;
        let version = tail.split(' ').next().unwrap_or("");
        // "26.12.1 WHQL (Recommended) File Size 956 MB Release Date 2026-12-16 Download" (by characters)
        let entry: String = tail.chars().take(160).collect();
        let entry = &entry[..entry.find(" Download").unwrap_or(entry.len())];
        let revision = &entry[..entry.find(" File Size").unwrap_or(entry.len())]; // i18n-ignore (AMD's page)
        if !is_gfx_version(version) || !revision.contains("WHQL") || best.as_ref().is_some_and(|b| !crate::intelcat::newer(version, &b.version, "")) {
            continue;
        }
        let Some(url) = gfx_link_in(section, version) else { continue };
        let after = |label: &str| entry.find(label).map(|i| entry[i + label.len()..].split(' ').map(String::from).collect::<Vec<_>>()).unwrap_or_default();
        let size = after("File Size "); // i18n-ignore (AMD's page)
        let size_mb = if size.get(1).is_some_and(|u| u == "MB") { size[0].parse().unwrap_or(0) } else { 0 };
        let date = after("Release Date ").first().filter(|d| is_date(d)).cloned().unwrap_or_default(); // i18n-ignore (AMD's page)
        best = Some(GfxInfo { version: version.to_string(), date, size_mb, url });
    }
    best
}

/// The page's one installer link for `version` ("…-26.12.1-win11-a.exe"); None when there is none
/// or more than one.
fn gfx_link_in(section: &str, version: &str) -> Option<String> {
    let mut found: Vec<String> = Vec::new();
    let mut rest = section;
    while let Some(i) = rest.find(GFX_LINK) {
        let tail = &rest[i + GFX_LINK.len()..];
        rest = tail;
        let Some(end) = tail.find(".exe").filter(|&e| e <= 64) else { continue };
        let url = format!("{GFX_LINK}{}.exe", &tail[..end]);
        if installable_gfx(&url, version) && !found.contains(&url) {
            found.push(url);
        }
    }
    (found.len() == 1).then(|| found.remove(0))
}

/// The package RigWise downloads: AMD's Adrenalin file name for that version on drivers.amd.com,
/// with a build suffix of lower-case letters, digits and dashes.
fn installable_gfx(url: &str, version: &str) -> bool {
    let suffix = url.strip_prefix(GFX_LINK).and_then(|n| n.strip_suffix(".exe")).and_then(|n| n.strip_prefix(version)).and_then(|n| n.strip_prefix('-'));
    is_gfx_version(version)
        && crate::drivers::https_host_in(url, &["drivers.amd.com"])
        && suffix.is_some_and(|s| !s.is_empty() && s.len() <= 40 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'))
}

fn gfx_running(pnp: &str) -> String {
    system::amd_software(pnp).1
}

/// Every AMD GPU the offer is for runs the offered version or a newer one.
fn gfx_all_in(o: &Offer) -> bool {
    !o.instances.is_empty()
        && o.instances.iter().all(|p| {
            let v = gfx_running(p);
            is_gfx_version(&v) && !crate::intelcat::newer(&o.version, &v, "")
        })
}

/// Where AMD's installers unpack unless told otherwise: a folder under C:\ that every signed-in
/// user may change, like NVIDIA's.
fn unpack_dir() -> PathBuf {
    PathBuf::from(format!("{}\\AMD", util::system_drive()))
}

/// How long to look for AMD Install Manager's own follow-up once AMD's installer has ended, and
/// how long to wait for it at most. On the BD790i (2026-12-18) it started 12 s before the installer
/// ended and took 94 s.
const FOLLOWUP_APPEAR: Duration = Duration::from_secs(30);
const FOLLOWUP_MAX: Duration = Duration::from_secs(20 * 60);

/// A process of AMD's that is still installing after the installer RigWise started has ended:
/// AMD Install Manager running `-InstallUpdates` (not its resident `-ForShowProgress` tray
/// instance), or anything running from AMD's unpack folder. Adrenalin 26.12.1 puts on AMD Install
/// Manager, whose first check (19:58, as SYSTEM through its scheduled task) found AMD Chipset Software
/// 8.08.12.551 older than 8.11.26.148, and whose `-InstallUpdates -Auto` (20:02:32, as SYSTEM, so
/// outside the installer's job object) downloaded AMDChipsetInstaller.exe into C:\AMD\
/// AMDSoftwareInstaller_DIME_Chipset and installed it until 20:04:06; the installer RigWise waited
/// for had ended at 20:02:44, and the PSP driver 5.53 it brought waited for a restart nobody was told
/// about (BD790i, AMD Install Manager 25.10.26338.1522).
/// `unpack`: count what runs from the unpack folder too (not while AMD's installer itself is still
/// open on its last page: it runs from there).
fn amd_followup(procs: &[(u32, String)], unpack: bool) -> Option<String> {
    let dir = format!("{}\\", unpack_dir().display()).to_lowercase();
    procs.iter().find_map(|(pid, exe)| {
        if *pid == std::process::id() || *pid == 0 {
            return None;
        }
        let low = exe.to_lowercase();
        if low == "amdinstallmanager.exe" && crate::procs::command_line(*pid).to_lowercase().contains("-installupdates") {
            return Some(exe.clone());
        }
        (unpack && crate::procs::image_path(*pid).to_lowercase().starts_with(&dir)).then(|| exe.clone())
    })
}

/// Wait for AMD's follow-up installs (`amd_followup`): look for one for `FOLLOWUP_APPEAR`, then wait
/// while one runs (gone in three looks in a row), at most `FOLLOWUP_MAX`. (seen one, still running)
fn wait_amd_followup(rep: &Reporter, unpack: bool) -> (bool, bool) {
    let start = Instant::now();
    let (mut seen, mut idle) = (false, 0);
    loop {
        match amd_followup(&crate::procs::list(), unpack) {
            Some(exe) => {
                if !seen {
                    log(&format!("AMD Adrenalin install: AMD's {exe} is still installing after the installer ended"));
                    rep.send(GFX_ITEM, "install", &tr!("显卡驱动已经装好；AMD 安装管理器正在接着装别的（常见的是芯片组软件），机灵等它装完再看要不要重启…"));
                }
                seen = true;
                idle = 0;
            }
            None => idle += 1,
        }
        if (seen && idle >= 3) || (!seen && start.elapsed() > FOLLOWUP_APPEAR) {
            return (seen, false);
        }
        if start.elapsed() > FOLLOWUP_MAX {
            return (seen, true);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Run AMD's Adrenalin package for this PC's AMD graphics.
fn install_gfx(ready: Ready, s: &Settings, rep: &Reporter) -> ItemResult {
    let Ready { o, mut r, dir, file } = ready;
    let o = &o;
    let item = GFX_ITEM;
    let fail = |r: ItemResult, msg: String, dir: Option<&Path>| failed(r, msg, dir, rep);
    let name = o.file_url.rsplit('/').next().unwrap_or_default();
    // a normal-rights program could swap Setup.exe or a DLL in there between unpacking and the
    // elevated run: made admin-only first (one that isn't is moved aside and deleted, as NVIDIA's)
    let unpack = unpack_dir();
    if let Err(e) = util::secure_scratch(&unpack) {
        return fail(r, tr!("没能把 AMD 的解压文件夹 {dir} 设成只有管理员能改，为了安全没有安装：{e}", dir = unpack.display(), e), Some(&dir));
    }
    r.checks.push(tr!("✔ AMD 的解压文件夹 {dir} 已设成只有管理员能改", dir = unpack.display()));

    let before: Vec<String> = o.instances.iter().map(|p| gfx_running(p)).collect();
    // a device already waiting for a restart says nothing about what AMD's installer does
    let waited_before: Vec<bool> = o.instances.iter().map(|p| system::device_waits_for_restart(p)).collect();
    // what AMD Install Manager may change after the installer (`amd_followup`)
    let chipset_before = installed_version();
    let pending_before = system::reboot_pending();
    rep.send(item, "install", &tr!("AMD 的安装程序已经打开：请在它的窗口里按提示点完，解压位置用默认的 {dir} 就行。装显卡驱动时屏幕会黑几秒；机灵会等它结束，再确认显卡用上了新驱动", dir = unpack.display()));
    log(&format!("AMD Adrenalin install: {before:?} -> {} ({name})", o.version));
    let tick = std::cell::Cell::new(0u32);
    let done = || {
        tick.set(tick.get() + 1);
        tick.get() % 2 == 0 && gfx_all_in(o)
    };
    let lingering = || rep.send(item, "install", &tr!("新驱动已经装上，正在等 AMD 的安装程序关闭…"));
    let waited = match util::run_and_wait(&file, &[], done, lingering, LINGER, MAX_WAIT) {
        Ok(w) => w,
        Err(e) => return fail(r, e, Some(&dir)),
    };
    // Windows may switch the device over a few seconds after the installer ends
    if waited.ended && !gfx_all_in(o) {
        for _ in 0..10 {
            std::thread::sleep(Duration::from_secs(2));
            if gfx_all_in(o) {
                break;
            }
        }
    }
    let code = waited.code;
    log(&format!("AMD Adrenalin install: exit {code:?}, ended {}, timed out {}", waited.ended, waited.timed_out));
    let (followed, still) = if waited.timed_out { (false, false) } else { wait_amd_followup(rep, waited.ended) };
    r.reboot = matches!(code, Some(3010) | Some(1641));
    let now: Vec<String> = o.instances.iter().map(|p| gfx_running(p)).collect();
    if gfx_all_in(o) {
        r.ok = true;
        r.verified = true;
        for (d, v) in o.devices.iter().zip(&now) {
            r.checks.push(tr!("✔ 已确认：{device} 现在用的是 {v}", device = d, v = format!("Adrenalin {v}")));
        }
        r.message = tr!("已更新到 {v}", v = o.version);
    } else if waited.timed_out {
        r.message = tr!("AMD 的安装程序 2 小时还没结束，机灵不再等它；装完后重新扫描就能看到结果");
    } else if matches!(code, Some(3010) | Some(1641)) || (code == Some(0) && o.instances.iter().zip(&waited_before).any(|(p, before)| !before && system::device_waits_for_restart(p))) {
        // the installer says so (3010 / 1641), or the device itself waits for a restart
        r.ok = true;
        r.reboot = true;
        r.checks.push(tr!("ℹ 现在读到的版本是 {now}，重启后再确认", now = now.join(", ")));
        r.message = tr!("安装程序已完成，重启电脑后生效");
    } else if matches!(code, Some(1602) | Some(1223)) {
        r.message = tr!("安装被取消了");
    } else if code == Some(0) {
        // exit 0 alone proves nothing (the unpacker's code, or cancelled on its last page)
        r.checks.push(tr!("⚠ 现在读到的版本还是 {now}", now = now.join(", ")));
        r.message = tr!("安装程序结束了，但显卡还在用原来的驱动，没能确认装上了新版本。重新扫描看看；还是旧版本的话，改用 AMD Software");
    } else {
        let msg = match code {
            Some(c) => tr!("安装没有完成（AMD 安装程序返回 {c}）", c),
            None => tr!("AMD 安装程序异常退出"),
        };
        return fail(r, msg, waited.ended.then_some(dir.as_path()));
    }
    // AMD Install Manager's own installs after the installer: say what changed and whether a restart is due
    let chipset_now = installed_version();
    if chipset_now != chipset_before && !chipset_now.is_empty() {
        r.checks.push(if chipset_before.is_empty() {
            tr!("ℹ AMD 安装管理器接着自己装上了 AMD Chipset Software {v}", v = chipset_now)
        } else {
            tr!("ℹ AMD 安装管理器接着自己把 AMD Chipset Software 从 {old} 更新到了 {v}", old = chipset_before, v = chipset_now)
        });
    }
    if still {
        r.checks.push(tr!("⚠ AMD 安装管理器 20 分钟还没装完，机灵不再等它；它装完后可能要重启电脑"));
    }
    if r.ok && !r.reboot && followed && !pending_before && system::reboot_pending() {
        r.reboot = true;
        r.checks.push(tr!("ℹ AMD 安装管理器接着装的驱动要重启电脑才能生效"));
        r.message = tr!("已更新到 {v}；AMD 安装管理器接着装的驱动要重启电脑才能完成", v = o.version);
    }
    log(&format!("AMD Adrenalin install: follow-up seen {followed}, still running {still}, chipset {chipset_before:?} -> {chipset_now:?}, restart {}", r.reboot));
    // the installer still open (its last page) keeps its folder
    if s.delete_installers && waited.ended {
        let _ = std::fs::remove_dir_all(&dir);
        r.checks.push(tr!("✔ 安装包已删除"));
    }
    if r.ok && r.reboot {
        system::mark_reboot_needed(&tr!("AMD 显卡驱动更新"));
    }
    rep.send(item, if r.ok { "done" } else { "error" }, &r.message);
    r
}

/// Download the package to `file` and check it: the size AMD's page gives, AMD's signature, Defender.
fn prepare_gfx(o: &Offer, file: &Path, defender: bool, rep: &Reporter, checks: &mut Vec<String>) -> Result<(), Stop> {
    let item = GFX_ITEM;
    let size = if o.size_mb > 0 { util::fmt_size(o.size_mb << 20) } else { "?".into() };
    rep.send(item, "download", &tr!("正在从 AMD 官网下载 {name}（约 {size}）…", name = package_name(o), size));
    let got = if crate::trust::kept(file, item) {
        std::fs::metadata(file).map(|m| m.len()).unwrap_or(0)
    } else {
        crate::drivers::patiently(item, rep, || crate::drivers::download_checked_ref(&o.file_url, file, item, rep, is_amd_url, REFERER))?
    };
    checks.push(tr!("✔ 从 AMD 官方服务器下载：{host}", host = crate::drivers::url_host(&o.file_url)));
    // AMD publishes no checksum; its page gives the size in MiB, rounded
    if o.size_mb > 0 {
        let mib = (got as f64 / 1048576.0).round() as u64;
        if mib.abs_diff(o.size_mb) > 1 {
            return Err(tr!("下载的文件大小（{got}）和 AMD 官网页面上写的（{page} MB）不一样，已拒绝安装", got = util::fmt_size(got), page = o.size_mb).into());
        }
        checks.push(tr!("✔ 文件大小和 AMD 官网页面上写的一致（{page} MB）", page = o.size_mb));
    }
    check_signed(file, defender, item, rep, checks)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cut down from amd.com's X870E page of 2026-12-17 (Windows 11 block, then the RAID entry).
    const PAGE: &str = r#"<button> Windows 11 - 64-Bit Edition </button><div class="accordion-body"><h3 class="category-title"> Driver </h3>
<article class="container-fluid driver-download-details"><div class="row"><div class="col-12"><h4>AMD Chipset Drivers</h4></div>
<div class="col-6 col-lg"><strong>Revision Number</strong><p>8.11.26.148</p></div><div class="col-6 col-lg"><strong>File Size</strong><p>79 MB</p></div>
<div class="col-6 col-lg"><strong>Release Date</strong><p> 2026-12-03 </p></div><div class="col-6 col-lg"><div class="button btn btn-Primary-Black">
<a href="https://drivers.amd.com/drivers/amd_chipset_software_8.11.26.148.exe" aria-label="Download AMD Chipset Drivers" role="button"><span> Download<sup>*</sup></span></a></div></div></div></article>
<article><h4>AMD RAID Driver</h4><strong>Revision Number</strong><p>8.03.24.733</p><strong>Release Date</strong><p>2026-04-1</p>
<a href="https://drivers.amd.com/drivers/amd_raid_software_8.03.24.733.zip">Download</a></article>
<button> Windows 10 - 64-Bit Edition </button><h4>AMD Chipset Drivers</h4><strong>Revision Number</strong><p>8.11.26.148</p>
<a href="https://drivers.amd.com/drivers/amd_chipset_software_8.11.26.148.exe">Download</a>
<a href="https://drivers.amd.com/drivers/amd_chipset_software_7.04.09.545.exe">older</a>"#;

    #[test]
    fn chipset_page() {
        let p = parse_chipset_page(PAGE).unwrap();
        assert_eq!(p, PageInfo { version: "8.11.26.148".into(), date: "2026-12-03".into(), url: "https://drivers.amd.com/drivers/amd_chipset_software_8.11.26.148.exe".into() });
        // a link the page doesn't also name as its Revision Number: nothing
        assert!(parse_chipset_page(&PAGE.replace("<p>8.11.26.148</p>", "<p>8.11.26.149</p>")).is_none());
        // odd file names are skipped
        assert!(parse_chipset_page(r#"<a href="https://drivers.amd.com/drivers/amd_chipset_software_8.11.26.148-evil.exe">"#).is_none());
        assert!(parse_chipset_page("<p>nothing</p>").is_none());
        assert!(installable(&p.url, &p.version));
        assert!(!installable("http://drivers.amd.com/drivers/amd_chipset_software_8.11.26.148.exe", "8.11.26.148"));
        assert!(!installable("https://drivers.amd.com.example.net/drivers/amd_chipset_software_8.11.26.148.exe", "8.11.26.148"));
        assert!(!installable(&p.url, "8.11.26"));
        assert!(is_version("8.11.26.148") && !is_version("8.11.26.148.1") && !is_version("8..26.148"));
    }

    /// Cut down from amd.com's Ryzen 9 7945HX page of 2026-12-18: the Windows 11 part (Auto-Detect,
    /// then Adrenalin), the Windows 10 part, the specifications naming both.
    const GFX_PAGE: &str = r#"<head><title>AMD Ryzen™ 9 7945HX Drivers and Downloads | Latest Version</title></head>
<h2 class="accordion-header"><button class="accordion-button collapsed" type="button"> Windows 11 - 64-Bit Edition </button></h2>
<div class="accordion-body"><h3 class="category-title"> Driver </h3><article class="container-fluid driver-download-details"><div class="row">
<div class="col-12"><h4>Auto-Detect and Install</h4></div><div class="col-6 col-lg"><strong>Revision Number</strong></div>
<div class="col-6 col-lg"><strong>File Size</strong><p>46 MB</p></div><div class="col-6 col-lg"><strong>Release Date</strong><p> 2026-12-16 </p></div>
<a href="https://drivers.amd.com/drivers/installer/26.20/whql/amd-software-adrenalin-edition-26.12.1-minimalsetup-261214_web.exe" role="button"><span> Download<sup>*</sup></span></a></div></article>
<article class="container-fluid driver-download-details"><div class="row"><div class="col-12"><h4>AMD Software: Adrenalin Edition</h4></div>
<div class="col-6 col-lg"><strong>Revision Number</strong><p>Adrenalin 26.12.1 WHQL (Recommended)</p></div><div class="col-6 col-lg"><strong>File Size</strong><p>956 MB</p></div>
<div class="col-6 col-lg"><strong>Release Date</strong><p> 2026-12-16 </p></div><div class="col-6 col-lg"><div class="button btn btn-Primary-Black">
<a href="https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe" aria-label="Download AMD Software: Adrenalin Edition" role="button"><span> Download<sup>*</sup></span></a></div></div>
<div class="card card-body mt-2"><p>For users with paired RDNA series graphics products, access the combined build linked in the release notes below.</p></div></article></div>
<h2 class="accordion-header"><button class="accordion-button collapsed" type="button"> Windows 10 - 64-Bit Edition </button></h2>
<article><h4>AMD Software: Adrenalin Edition</h4><strong>Revision Number</strong><p>Adrenalin 26.11.2 WHQL (Recommended)</p><strong>File Size</strong><p>950 MB</p>
<strong>Release Date</strong><p> 2026-11-20 </p><a href="https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.11.2-win10-a.exe">Download</a></article>
<dl><dt>*OS Support</dt><dd> Windows 11 - 64-Bit Edition , Windows 10 - 64-Bit Edition , RHEL x86 64-Bit </dd></dl>"#;

    #[test]
    fn adrenalin_page() {
        let info = |v: &str, d: &str, mb: u64, url: &str| GfxInfo { version: v.into(), date: d.into(), size_mb: mb, url: url.into() };
        let win11 = info("26.12.1", "2026-12-16", 956, "https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe");
        assert_eq!(read_gfx_page(GFX_PAGE, "ryzen 9 7945hx", true), Ok(win11.clone()));
        assert_eq!(parse_gfx_page(GFX_PAGE, false), Some(info("26.11.2", "2026-11-20", 950, "https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.11.2-win10-a.exe")));
        // another model's page (a redirect, a 404 page) is never read
        assert!(read_gfx_page(GFX_PAGE, "ryzen 9 7940hs", true).is_err());
        assert!(read_gfx_page(&GFX_PAGE.replace("AMD Ryzen™ 9 7945HX Drivers", "404 Page Not Found"), "ryzen 9 7945hx", true).is_err());
        // the 3400G's wording and Vega build
        let vega = GFX_PAGE.replace("Adrenalin 26.12.1 WHQL (Recommended)", "Adrenalin 26.12.1 (WHQL Recommended)").replace("26.12.1-win11-a.exe", "26.12.1-win11-dec-vega-polaris.exe");
        assert_eq!(parse_gfx_page(&vega, true).map(|p| p.url), Some("https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-dec-vega-polaris.exe".into()));
        // not WHQL (an optional driver), a link the revision doesn't name, two links for one version, odd names: nothing
        assert!(parse_gfx_page(&GFX_PAGE.replace("26.12.1 WHQL (Recommended)", "26.12.1 (Optional)"), true).is_none());
        assert!(parse_gfx_page(&GFX_PAGE.replace("<p>Adrenalin 26.12.1 WHQL", "<p>Adrenalin 26.12.2 WHQL"), true).is_none());
        assert!(parse_gfx_page(&GFX_PAGE.replace("win11-a.exe\" aria", "win11-a.exe\"></a><a href=\"https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-b.exe\" aria"), true).is_none());
        assert!(parse_gfx_page(&GFX_PAGE.replace("26.12.1-win11-a.exe", "26.12.1-win11-A.exe"), true).is_none());
        assert!(parse_gfx_page(&GFX_PAGE.replace("26.12.1-win11-a.exe", "26.12.1-../x.exe"), true).is_none());
        // no size shown: still read, the download is then only checked by AMD's signature
        assert_eq!(parse_gfx_page(&GFX_PAGE.replace("<p>956 MB</p>", "<p></p>"), true).map(|p| p.size_mb), Some(0));
        assert!(installable_gfx(&win11.url, "26.12.1"));
        assert!(!installable_gfx("http://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe", "26.12.1"));
        assert!(!installable_gfx("https://drivers.amd.com.example.net/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe", "26.12.1"));
        assert!(!installable_gfx(&win11.url, "26.12.2"));
        assert!(!installable_gfx("https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-.exe", "26.12.1"));
    }

    #[test]
    fn adrenalin_page_of_gpu() {
        let p = |g: &str, c: &str| gfx_page(g, c).map(|(u, m)| (u.trim_start_matches(SUPPORT).to_string(), m)).ok();
        let some = |u: &str, m: &str| Some((u.to_string(), m.to_string()));
        assert_eq!(p("AMD Radeon(TM) 610M", "AMD Ryzen 9 7945HX with Radeon Graphics"), some("processors/ryzen/ryzen-7000-series/amd-ryzen-9-7945hx.html", "ryzen 9 7945hx"));
        assert_eq!(p("AMD Radeon 780M Graphics", "AMD Ryzen 7 8700G w/ Radeon 780M Graphics"), some("processors/ryzen/ryzen-8000-series/amd-ryzen-7-8700g.html", "ryzen 7 8700g"));
        assert_eq!(p("AMD Radeon(TM) Graphics", "AMD Ryzen 7 9700X 8-Core Processor"), some("processors/ryzen/ryzen-9000-series/amd-ryzen-7-9700x.html", "ryzen 7 9700x"));
        assert_eq!(p("AMD Radeon(TM) Graphics", "AMD Ryzen 9 7950X3D 16-Core Processor"), some("processors/ryzen/ryzen-7000-series/amd-ryzen-9-7950x3d.html", "ryzen 9 7950x3d"));
        assert_eq!(p("AMD Radeon(TM) RX Vega 11 Graphics", "AMD Ryzen 5 3400G with Radeon Vega Graphics"), some("processors/ryzen/ryzen-3000-series/amd-ryzen-5-3400g.html", "ryzen 5 3400g"));
        assert_eq!(p("AMD Radeon 890M Graphics", "AMD Ryzen AI 9 HX 370 w/ Radeon 890M"), some("processors/ryzen/ryzen-ai-300-series/amd-ryzen-ai-9-hx-370.html", "ryzen ai 9 hx 370"));
        assert_eq!(p("AMD Radeon RX 9070 XT", "AMD Ryzen 7 8700G w/ Radeon 780M Graphics"), some("graphics/radeon-rx/radeon-rx-9000-series/amd-radeon-rx-9070-xt.html", "radeon rx 9070 xt"));
        assert_eq!(p("AMD Radeon RX 7900 XTX #2", ""), some("graphics/radeon-rx/radeon-rx-7000-series/amd-radeon-rx-7900-xtx.html", "radeon rx 7900 xtx"));
        assert_eq!(p("AMD Radeon RX 6800M", "AMD Ryzen 9 5900HX with Radeon Graphics"), some("graphics/radeon-rx/radeon-rx-6000-series/amd-radeon-rx-6800m.html", "radeon rx 6800m"));
        // not known: professional cards, Polaris, a discrete card without RX, an Intel CPU, unknown model names
        assert_eq!(p("AMD Radeon PRO W7900", "AMD Ryzen 9 7950X 16-Core Processor"), None);
        assert_eq!(p("Radeon RX 580 Series", "AMD Ryzen 5 3600 6-Core Processor"), None);
        assert_eq!(p("AMD Radeon VII", "AMD Ryzen 9 9950X 16-Core Processor"), None);
        assert_eq!(p("AMD Radeon(TM) Graphics", "Intel(R) Core(TM) i9-13900KS"), None);
        assert_eq!(p("AMD Radeon 8060S Graphics", "AMD RYZEN AI MAX+ 395 w/ Radeon 8060S"), None);
        assert_eq!(p("AMD Radeon(TM) Graphics", "AMD Ryzen 7 PRO 8700G w/ Radeon 780M Graphics"), None);
    }

    #[test]
    fn an_old_chipset_entry_does_not_count() {
        let a = |name: &str, v: &str| InstalledApp { name: name.into(), version: v.into(), ..Default::default() };
        assert_eq!(newest_entry(&[a("AMD Chipset Software", "8.08.12.551"), a("AMD Chipset Software", "8.11.26.148"), a("AMD Software", "26.12.1")]), "8.11.26.148");
        assert_eq!(newest_entry(&[]), "");
    }

    #[test]
    fn adrenalin_offer() {
        // newer by version and released after the running driver's date
        assert_eq!(gfx_newer("26.12.1", "2026-12-16", "26.8.1", "2026-08-17"), Some(true));
        assert_eq!(gfx_newer("26.12.1", "2026-12-16", "26.12.1", "2026-11-30"), Some(false));
        assert_eq!(gfx_newer("26.11.2", "2026-11-20", "26.12.1", "2026-11-30"), Some(false));
        assert_eq!(gfx_newer("26.12.1", "2026-12-16", "26.8.1", "2026-12-17"), None);
        // AMD's preview driver has four parts: not "already the newest"
        assert_eq!(gfx_newer("26.12.1", "2026-12-16", "23.30.13.01", "2023-11-10"), None);
        // no AMD Software version to compare (a driver from Windows Update): nothing offered
        assert_eq!(gfx_newer("26.12.1", "2026-12-16", "", "2026-08-17"), None);
        assert_eq!(gfx_newer("26.12.1", "", "26.8.1", "2026-08-17"), None);
        let url = "https://drivers.amd.com/drivers/whql-amd-software-adrenalin-edition-26.12.1-win11-a.exe";
        let gpu = |name: &str, url: &str, newer: bool| GfxGpu { name: name.into(), pnp: format!("PCI\\{name}"), current: "26.8.1".into(), latest: "26.12.1".into(), date: "2026-12-16".into(), size_mb: 956, file_url: url.into(), newer, page: "p".into(), ..Default::default() };
        let (o, note) = gfx_offer(&[gpu("610M", url, true)]);
        let o = o.unwrap();
        assert!(o.can_install && note.is_empty() && o.kind == KIND_GFX && o.id == GFX_ITEM && o.instances == ["PCI\\610M"] && o.version == "26.12.1");
        assert_eq!(package_name(&o), "AMD Software: Adrenalin Edition 26.12.1");
        // nothing newer: no offer, no note
        assert_eq!(gfx_offer(&[gpu("610M", url, false)]), (None, String::new()));
        // two AMD GPUs with different builds, or one not compared: no button, a note
        let b = url.replace("win11-a", "win11-b");
        let (o, note) = gfx_offer(&[gpu("610M", url, true), gpu("RX 9070 XT", &b, false)]);
        assert!(o.is_none() && !note.is_empty());
        let (o, note) = gfx_offer(&[gpu("610M", url, true), gpu("PRO W7900", "", false)]);
        assert!(o.is_none() && !note.is_empty());
        // the same build: one offer for both
        let (o, _) = gfx_offer(&[gpu("610M", url, true), gpu("RX 6800 XT", url, false)]);
        assert_eq!(o.unwrap().devices, ["610M", "RX 6800 XT"]);
    }

    /// AMD Install Manager counts as installing by its command line: a stand-in (cmd.exe copied under
    /// that name into a temp folder) started with "-InstallUpdates -Auto", as AMD's own was.
    #[test]
    fn followup_by_command_line() {
        let dir = std::env::temp_dir().join(format!("rigwise-amd-followup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("AMDInstallManager.exe");
        std::fs::copy(r"C:\Windows\System32\cmd.exe", &exe).unwrap();
        let mut c = std::process::Command::new(&exe)
            .args(["/d", "/c", "ping -n 3 127.0.0.1 >nul & rem -InstallUpdates -Auto"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let seen = amd_followup(&crate::procs::list(), false);
        let _ = c.kill();
        let _ = c.wait();
        std::thread::sleep(Duration::from_millis(200));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(seen.as_deref(), Some("AMDInstallManager.exe"));
    }

    /// What `wait_amd_followup` sees on this PC now (read-only): AMD Install Manager's processes with
    /// their command lines, and whether anything of AMD's counts as still installing.
    /// cargo test --lib live_amd_followup -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_amd_followup() {
        let procs = crate::procs::list();
        for (pid, exe) in procs.iter().filter(|(_, e)| e.eq_ignore_ascii_case("AMDInstallManager.exe")) {
            println!("{pid} {exe}: {:?}", crate::procs::command_line(*pid));
        }
        let t = Instant::now();
        println!("installing now: {:?} (with the unpack folder), {:?} (without), {} ms", amd_followup(&procs, true), amd_followup(&procs, false), t.elapsed().as_millis());
        println!("AMD Chipset Software {:?}, restart pending {}", installed_version(), system::reboot_pending());
    }

    /// Reads this PC's AMD graphics pages (RIGWISE_AMD_GFX="<GPU name>|<CPU name>" for another
    /// model's), then downloads the Adrenalin package the first one links to into a temp folder and
    /// runs every check `install` runs before it starts the installer: the page's size, AMD's
    /// signature, Defender. Nothing is installed. RIGWISE_AMD_GFX_READ_ONLY=1 skips the download.
    /// cargo test --lib live_amd_adrenalin_prepare -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_amd_adrenalin_prepare() {
        let build: u32 = crate::system::os_build().parse().unwrap_or(0);
        let (gpus, cpu) = match std::env::var("RIGWISE_AMD_GFX") {
            Ok(v) => {
                let (g, c) = v.split_once('|').expect("GPU|CPU");
                (vec![crate::system::Gpu { name: g.into(), vendor: "amd".into(), device_id: String::new(), pnp: String::new(), driver_version: String::new(), friendly_version: String::new(), driver_date: String::new() }], c.to_string())
            }
            Err(_) => {
                let w = crate::system::wmi().unwrap();
                let cpu = crate::system::wmi_rows(&w, "SELECT Name FROM Win32_Processor").into_iter().next().map(|r| crate::system::var_str(r.get("Name"))).unwrap_or_default();
                (crate::system::gpus_numbered(&w), cpu.trim().to_string())
            }
        };
        let t = Instant::now();
        let c = check_gfx(&gpus, &cpu, build >= 22000).expect("an AMD GPU");
        println!("{cpu} · Windows build {build} · {:.1} s", t.elapsed().as_secs_f64());
        for x in &c.gpus {
            println!("{}: runs {:?} ({})\n  {}\n  page {:?} ({}, {} MB) {}\n  newer {} error {:?}", x.name, x.current, x.driver_date, x.page, x.latest, x.date, x.size_mb, x.file_url, x.newer, x.error);
        }
        println!("offer {:?}\nnote {:?}", c.offer, c.note);
        if std::env::var("RIGWISE_AMD_GFX_READ_ONLY").is_ok() {
            return;
        }
        let x = c.gpus.iter().find(|x| !x.file_url.is_empty()).expect("a page with a package");
        let o = Offer { id: GFX_ITEM.into(), kind: KIND_GFX.into(), version: x.latest.clone(), size_mb: x.size_mb, can_install: installable_gfx(&x.file_url, &x.latest), file_url: x.file_url.clone(), ..Default::default() };
        assert!(o.can_install);
        // a new, empty folder of its own: the file is untrusted until checked
        let dir = std::env::temp_dir().join(format!("rigwise-amd-adrenalin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut checks = vec![];
        let t = Instant::now();
        let r = prepare_gfx(&o, &dir.join(o.file_url.rsplit('/').next().unwrap()), true, &Reporter::silent("amd"), &mut checks);
        println!("  {:.1} s", t.elapsed().as_secs_f64());
        for c in &checks {
            println!("  {c}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        r.expect("prepare");
    }

    /// Reads AMD's X870E page (RIGWISE_AMD_CHIPSET="B650" for another), then downloads the package
    /// it links to into a temp folder and runs every check `install` runs before it starts the
    /// installer: complete download, AMD's signature, Defender. Nothing is installed.
    #[test]
    #[ignore]
    fn live_amd_chipset_prepare() {
        let chip = std::env::var("RIGWISE_AMD_CHIPSET").unwrap_or_else(|_| "X870E".into());
        let (name, socket) = crate::guide::amd_chipset_of(&chip).expect("chipset");
        let page = crate::guide::amd_chipset_page(name, socket);
        let p = page_info(&page).expect("page");
        println!("{page}\n  {} ({}) {}", p.version, p.date, p.url);
        let o = Offer { id: ITEM.into(), chipset: name.into(), version: p.version.clone(), date: p.date, page, can_install: installable(&p.url, &p.version), file_url: p.url, ..Default::default() };
        assert!(o.can_install);
        let dir = std::env::temp_dir().join("rigwise-amd-chipset");
        std::fs::create_dir_all(&dir).unwrap();
        let mut checks = vec![];
        let t = Instant::now();
        let r = prepare(&o, &dir.join(format!("amd_chipset_software_{}.exe", o.version)), true, &Reporter::silent("amd"), &mut checks);
        println!("  {:.1} s", t.elapsed().as_secs_f64());
        for c in &checks {
            println!("  {c}");
        }
        let _ = std::fs::remove_dir_all(&dir);
        r.expect("prepare");
        println!("installed here: {:?}", installed_version());
    }
}
