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
use crate::verify::{self, ScanState, SigState};

/// The item id of the chipset package in install progress and results.
pub const ITEM: &str = "amd:chipset";
/// The certificate name on AMD's installers (chipset software and Adrenalin, 2026-12).
const SIGNER: &str = "Advanced Micro Devices";
const REFERER: &str = "https://www.amd.com/";
const PAGE_HOURS: u64 = 6;
const MAX_PAGE: usize = 4 << 20;
const LINGER: Duration = Duration::from_secs(10 * 60);
const MAX_WAIT: Duration = Duration::from_secs(2 * 3600);

/// A newer AMD chipset package than the one installed.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Offer {
    /// `ITEM`
    pub id: String,
    /// "X870E"
    pub chipset: String,
    /// installed AMD Chipset Software version ("" = none)
    pub current: String,
    pub version: String,
    /// "2026-12-03" ("" = not on the page)
    pub date: String,
    /// AMD's page for the chipset
    pub page: String,
    pub can_install: bool,
    #[serde(skip)]
    pub file_url: String,
}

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
    let current = crate::guide::find_app(apps, &["amd chipset software"]).map(|a| a.version.clone()).unwrap_or_default();
    let mut c = Check { chipset: name.into(), ..Default::default() };
    match page_info(&page) {
        Ok(p) => {
            log(&format!("AMD chipset page {name}: {} ({}), installed {current:?}", p.version, p.date));
            c.latest = p.version.clone();
            if crate::intelcat::newer(&p.version, &current, "") {
                c.offer = Some(Offer {
                    id: ITEM.into(),
                    chipset: name.into(),
                    current,
                    can_install: installable(&p.url, &p.version),
                    version: p.version,
                    date: p.date,
                    page,
                    file_url: p.url,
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

static PAGES: Mutex<Vec<(String, Instant, PageInfo)>> = Mutex::new(Vec::new());

fn page_info(page: &str) -> Result<PageInfo, String> {
    if let Ok(c) = PAGES.lock() {
        if let Some((_, _, p)) = c.iter().find(|(u, t, _)| u == page && t.elapsed() < Duration::from_secs(PAGE_HOURS * 3600)) {
            return Ok(p.clone());
        }
    }
    let p = parse_chipset_page(&fetch(page)?).ok_or_else(|| tr!("AMD 官网的芯片组驱动页面格式变了，读不出版本"))?;
    if let Ok(mut c) = PAGES.lock() {
        c.retain(|(u, _, _)| u != page);
        c.push((page.to_string(), Instant::now(), p.clone()));
    }
    Ok(p)
}

fn is_amd_url(url: &str) -> bool {
    crate::drivers::https_host_in(url, &["amd.com"])
}

fn fetch(page: &str) -> Result<String, String> {
    use std::io::Read;
    if !is_amd_url(page) {
        return Err(tr!("下载地址（{host}）不是官方网站，已拒绝", host = crate::drivers::url_host(page)));
    }
    let r = crate::drivers::http()?.get(page).timeout(Duration::from_secs(30)).send().map_err(|e| e.to_string())?;
    if !is_amd_url(r.url().as_str()) {
        return Err(tr!("下载地址被跳转到了非官方网站（{host}），已停止下载", host = crate::drivers::url_host(r.url().as_str())));
    }
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    let mut body = Vec::new();
    r.take(MAX_PAGE as u64 + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
    if body.len() > MAX_PAGE {
        return Err(tr!("AMD 官网的芯片组驱动页面格式变了，读不出版本"));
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

/// The installed AMD Chipset Software version, straight from the uninstall entries (cheap enough
/// to ask every few seconds while AMD's installer runs): the highest, in case an old entry was
/// left behind beside the new one.
fn installed_version() -> String {
    let hk = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut best = String::new();
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        let Ok(root) = hk.open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall", KEY_READ | view) else { continue };
        for name in root.enum_keys().flatten() {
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

fn result_for(o: &Offer) -> ItemResult {
    ItemResult {
        id: ITEM.into(),
        name: format!("AMD Chipset Software {}", o.version), // i18n-ignore (product name)
        ok: false,
        verified: false,
        reboot: false,
        message: String::new(),
        checks: vec![],
        action: None,
        blockers: vec![],
        cancelled: false,
    }
}

fn is_in(o: &Offer) -> bool {
    let v = installed_version();
    !v.is_empty() && !crate::intelcat::newer(&o.version, &v, "")
}

/// Installed already (an earlier click, AMD Software): nothing to download.
pub fn already_installed(o: &Offer) -> Option<ItemResult> {
    is_in(o).then(|| {
        let mut r = result_for(o);
        r.ok = true;
        r.verified = true;
        r.message = tr!("已经装好了，设备已经在用这个版本");
        r
    })
}

/// Download, check and run AMD's chipset package.
pub fn install(o: &Offer, s: &Settings, rep: &Reporter) -> ItemResult {
    let mut r = result_for(o);
    let item = ITEM;
    let fail = |mut r: ItemResult, msg: String, dir: Option<&std::path::Path>| -> ItemResult {
        if let Some(d) = dir {
            let _ = std::fs::remove_dir_all(d);
        }
        r.message = tr!("{msg}。可以改用 AMD Software，或者点“官方页面”从 AMD 下载", msg);
        rep.send(item, "error", &r.message);
        r
    };
    if !o.can_install || !installable(&o.file_url, &o.version) {
        return fail(r, tr!("这个安装包机灵不能直接安装"), None);
    }
    // the elevated app runs this file: only from the admin-only downloads folder
    if util::private_dir().is_none() {
        return fail(r, tr!("机灵的下载文件夹权限没设置好，为了安全不运行下载的安装程序"), None);
    }
    // the version was checked to be four numbers: safe in a folder name
    let dir = sub_dir("downloads").join(format!("amd_chipset_{}", o.version));
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(format!("amd_chipset_software_{}.exe", o.version));
    if let Err(e) = prepare(o, &file, s.defender_scan, rep, &mut r.checks) {
        return fail(r, e, Some(&dir));
    }

    let before = installed_version();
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
fn prepare(o: &Offer, file: &std::path::Path, defender: bool, rep: &Reporter, checks: &mut Vec<String>) -> Result<(), String> {
    let item = ITEM;
    rep.send(item, "download", &tr!("正在从 AMD 官网下载 AMD Chipset Software {v}…", v = o.version));
    crate::drivers::download_checked_ref(&o.file_url, file, item, rep, is_amd_url, REFERER)?;
    checks.push(tr!("✔ 从 AMD 官方服务器下载：{host}", host = crate::drivers::url_host(&o.file_url)));
    rep.send(item, "verify", &tr!("正在检查数字签名和病毒扫描…"));
    let sig = verify::authenticode(file);
    if sig.state != SigState::Valid || sig.signer != SIGNER {
        return Err(tr!("签名检查没通过（{signer} {detail}），已拒绝安装", signer = sig.signer, detail = sig.detail));
    }
    checks.push(tr!("✔ 数字签名有效：{signer}", signer = sig.signer));
    if defender {
        rep.send(item, "verify", &tr!("正在用 Microsoft Defender 扫描…"));
        let scan = verify::defender_scan(file);
        match scan.state {
            ScanState::Clean => checks.push(format!("✔ {}", scan.detail)),
            ScanState::Threat => return Err(tr!("{detail}，已拒绝安装", detail = scan.detail)),
            ScanState::Unavailable => checks.push(format!("⚠ {}", scan.detail)),
        }
    }
    Ok(())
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
