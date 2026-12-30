//! Windows Update Agent: search, download and install (drivers and Windows updates),
//! with real percentages read from the download/install jobs.

use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, Ref, BSTR};
use windows::Win32::Foundation::{REGDB_E_IIDNOTREG, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::UpdateAgent::*;
use windows::Win32::System::Variant::VARIANT;

use crate::apps::ItemResult;
use crate::progress::Reporter;
use crate::system;
use crate::util::fmt_size;

/// Windows Update classification "Upgrades" (feature updates).
const UPGRADES_CATEGORY: &str = "3689bdc8-b205-4af4-8d4a-a63924c5e9d5";
/// Windows Update classification "Definition Updates" (Defender's security intelligence: Windows
/// installs these by itself several times a day; checked 2026-12-17 on KB2267602).
const DEFINITIONS_CATEGORY: &str = "e0789628-ce08-4437-be74-2495b842f43b";

#[derive(Serialize, Clone, Debug)]
pub struct DriverUpdate {
    pub id: String,
    pub title: String,
    pub maker: String,
    pub class: String,
    pub date: String,
    pub size: u64,
    pub size_text: String,
    /// the hardware ID the driver is offered for (lower case)
    pub hwid: String,
    /// the INF's name for the device or extension (IWindowsDriverUpdate::DriverModel)
    pub model: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct WinUpdate {
    pub id: String,
    pub title: String,
    pub kb: String,
    pub size: u64,
    pub size_text: String,
    pub severity: String,
    pub category: String,
    pub optional: bool,
    pub big: bool, // feature update / OS upgrade
    /// Defender definitions: Windows installs them by itself anyway
    pub definitions: bool,
    /// Windows' own guess before installing (InstallationBehavior.RebootBehavior): 0 never needs a
    /// restart, 1 always does, 2 may ask for one (cumulative updates usually say 2)
    pub reboot: u8,
}

pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

pub fn err(e: windows::core::Error) -> String {
    let h = e.code().0 as u32;
    let code = format!("0x{h:08X}");
    match h {
        0x8024402C | 0x80072EE7 | 0x80072EFD | 0x80072EE2 | 0x80072EFE | 0x80072EFF => tr!("Windows 更新出错 {code}（连不上 Windows 更新服务器，检查一下网络）", code),
        // WU_E_PT_ENDPOINT_UNREACHABLE: no way to the server. An offline PC gets it (9800X3D + 4080
        // SUPER, 2026-12-23), one whose policy keeps it away from Microsoft's servers too
        0x80240438 => tr!("Windows 更新出错 {code}（连不上 Windows 更新服务器：多半是网络断了，也可能是系统策略不让连）", code),
        0x8024500C => tr!("Windows 更新出错 {code}（Windows 更新被系统策略或代理阻止）", code),
        0x80070005 => tr!("Windows 更新出错 {code}（需要管理员权限）", code),
        0x8024001E => tr!("Windows 更新出错 {code}（Windows 更新服务正在关闭，稍后再试）", code),
        0x80240016 => tr!("Windows 更新出错 {code}（Windows 更新正在安装别的东西，稍后再试）", code),
        0x8024A000 => tr!("Windows 更新出错 {code}（Windows 更新服务正忙）", code),
        _ => tr!("Windows 更新出错 {code}", code),
    }
}

/// A search that failed (`err`'s text) because Windows Update's servers couldn't be reached: worth
/// another try by itself later. A proxy, a policy or a stopped service isn't.
pub fn is_offline(error: &str) -> bool {
    ["0x8024402C", "0x80072EE7", "0x80072EFD", "0x80072EE2", "0x80072EFE", "0x80072EFF", "0x80240438"].iter().any(|c| error.contains(c))
}

/// A process's first call to the update service, made until it works, while the scans that came with
/// it wait. Windows' own client part sets itself up during that call, and with other threads busy with
/// COM it fails with 0x80040155 ("Failed to find proxy registration"): at every start of the app,
/// where all scans begin at once (8 of 8 on the 13900KS, 2026-12-23), and never when made 6 s later.
/// The same call works 0.1 s after that, and so do all later ones.
fn first_call(s: &IUpdateSession) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for _ in 0..20 {
            match unsafe { s.CreateUpdateSearcher().and_then(|x| x.GetTotalHistoryCount()) } {
                Err(e) if e.code() == REGDB_E_IIDNOTREG => std::thread::sleep(Duration::from_millis(100)),
                _ => return,
            }
        }
        crate::util::log("Windows Update: no proxy registration after 20 tries");
    });
}

pub(crate) fn session() -> Result<IUpdateSession, String> {
    com_init();
    unsafe {
        let s: IUpdateSession = CoCreateInstance(&UpdateSession, None, CLSCTX_INPROC_SERVER).map_err(err)?;
        first_call(&s);
        let _ = s.SetClientApplicationID(&BSTR::from("RigWise"));
        Ok(s)
    }
}

/// The updates found, and whether Windows searched everything: the call can succeed although some
/// of the search failed (`ISearchResult::ResultCode`).
pub(crate) fn search(s: &IUpdateSession, criteria: &str) -> Result<(IUpdateCollection, bool), String> {
    unsafe {
        let searcher = s.CreateUpdateSearcher().map_err(err)?;
        let r = searcher.Search(&BSTR::from(criteria)).map_err(err)?;
        let whole = search_result(r.ResultCode().map_err(err)?)?;
        if !whole {
            crate::util::log(&format!("Windows Update search for \"{criteria}\" succeeded with errors"));
        }
        Ok((r.Updates().map_err(err)?, whole))
    }
}

/// What isn't installed, hidden updates aside, as a search criterion. `kind` is "Driver", "Software" or
/// "" (both). Without a DeploymentAction Windows assumes 'Installation' and leaves out, without a word,
/// what Settings lists with a "Download & install" link of its own: KB5143899 (COLORFUL X870E,
/// 2026-12-25), while the page said that Windows was up to date.
fn offered_criteria(kind: &str, optional: bool) -> String {
    let mut c = "IsInstalled=0 and IsHidden=0".to_string();
    if !kind.is_empty() {
        c += &format!(" and Type='{kind}'");
    }
    if optional && kind != "Driver" {
        c = format!("({c}) or (IsInstalled=0 and IsHidden=0 and Type='Software' and DeploymentAction='OptionalInstallation')");
    }
    c
}

/// Everything Windows Update offers, the optional updates too. Microsoft documents that action
/// (`daOptionalInstallation`), but not its name in a search: a Windows that refuses it
/// (WU_E_INVALID_CRITERIA) is asked the old way, or nothing at all would be found there.
fn search_offered(s: &IUpdateSession, kind: &str) -> Result<(IUpdateCollection, bool), String> {
    match search(s, &offered_criteria(kind, true)) {
        Err(e) if e.contains("0x80240032") => {
            crate::util::log("Windows Update: this Windows can't search for optional updates, they aren't listed");
            search(s, &offered_criteria(kind, false))
        }
        r => r,
    }
}

/// A search of the local Windows Update database, without asking a server: about a second. Here too
/// Windows leaves out optional updates unless they are asked for: looking for KB5143899 by its id found
/// nothing (2026-12-25). `criteria` mustn't hold an "or", which Windows takes only between whole groups.
fn search_local(s: &IUpdateSession, criteria: &str) -> Option<IUpdateCollection> {
    unsafe {
        let searcher = s.CreateUpdateSearcher().ok()?;
        let _ = searcher.SetOnline(VARIANT_FALSE);
        searcher
            .Search(&BSTR::from(format!("({criteria}) or ({criteria} and DeploymentAction='OptionalInstallation')")))
            .or_else(|_| searcher.Search(&BSTR::from(criteria)))
            .and_then(|r| r.Updates())
            .ok()
    }
}

/// Ok(false) = "succeeded with errors": the list may be short.
#[allow(non_upper_case_globals)]
fn search_result(code: OperationResultCode) -> Result<bool, String> {
    match code {
        orcSucceeded => Ok(true),
        orcFailed | orcAborted => Err(tr!("Windows 更新出错 {code}", code = if code == orcFailed { "orcFailed" } else { "orcAborted" })),
        _ => Ok(false),
    }
}

fn ole_date(d: f64) -> String {
    if d <= 0.0 {
        return String::new();
    }
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30).unwrap();
    base.checked_add_days(chrono::Days::new(d.floor() as u64))
        .map(|x| x.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// OLE date (UTC, as Windows Update stores it) -> local "YYYY-MM-DD HH:MM".
pub(crate) fn ole_datetime(d: f64) -> String {
    if d <= 0.0 {
        return String::new();
    }
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30).unwrap().and_hms_opt(0, 0, 0).unwrap();
    let secs = (d * 86400.0).round() as i64;
    let utc = base + chrono::Duration::seconds(secs);
    chrono::DateTime::<chrono::Utc>::from_naive_utc_and_offset(utc, chrono::Utc)
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

fn kbs_of(u: &IUpdate) -> Vec<String> {
    let mut v = Vec::new();
    unsafe {
        if let Ok(c) = u.KBArticleIDs() {
            for i in 0..c.Count().unwrap_or(0) {
                if let Ok(b) = c.get_Item(i) {
                    v.push(format!("KB{b}"));
                }
            }
        }
    }
    v
}

fn update_id(u: &IUpdate) -> String {
    unsafe { u.Identity().and_then(|i| i.UpdateID()).map(|b| b.to_string()).unwrap_or_default() }
}

/// Installed, only waiting for the restart.
fn waits_for_restart(u: &IUpdate) -> bool {
    unsafe { u.cast::<IUpdate2>().and_then(|u2| u2.RebootRequired()).map(|b| b.as_bool()).unwrap_or(false) }
}

/// Windows leaves it to the user. Two marks, and an update may carry only one: KB5143899 was offered
/// for optional installation with BrowseOnly false and AutoSelectOnWebSites true (2026-12-25).
fn is_optional(u: &IUpdate) -> bool {
    unsafe {
        u.DeploymentAction().map(|a| a == daOptionalInstallation).unwrap_or(false)
            || u.cast::<IUpdate3>().and_then(|u3| u3.BrowseOnly()).map(|b| b.as_bool()).unwrap_or(false)
    }
}

fn size_of(u: &IUpdate) -> u64 {
    unsafe { u.MaxDownloadSize().ok().map(|d| dec_bytes(&d)).unwrap_or(0) }
}

fn min_size_of(u: &IUpdate) -> u64 {
    unsafe { u.MinDownloadSize().ok().map(|d| dec_bytes(&d)).unwrap_or(0) }
}

fn dec_bytes(d: &windows::Win32::Foundation::DECIMAL) -> u64 {
    unsafe { windows::Win32::System::Ole::VarR8FromDec(d).ok().map(|f| f.max(0.0) as u64).unwrap_or(0) }
}

/// The size worth showing for a non-driver update; 0 = Windows decides what to download.
/// MaxDownloadSize adds up every express / differential payload Windows could pick for any PC:
/// a monthly cumulative update reports about 90 GB and Defender definitions about 1.6 GB, both with
/// MinDownloadSize 0 (seen 2026-12-12), while the real download is a fraction of that.
fn shown_size(max: u64, min: u64) -> u64 {
    if max > 1 << 30 && (min == 0 || max > min.saturating_mul(4)) { 0 } else { max }
}

/// Translation key; shown with `i18n::t`.
const SIZE_ON_DEMAND: &str = tk!("大小不定");

/// Updates that are installed but only take effect after a restart (what Windows Settings shows as
/// "Pending restart"). Searches the local Windows Update database only, so it is quick.
pub fn pending_restart() -> Vec<String> {
    let Ok(s) = session() else { return vec![] };
    let Some(ups) = search_local(&s, "RebootRequired=1") else { return vec![] };
    unsafe {
        let mut out = Vec::new();
        for i in 0..ups.Count().unwrap_or(0) {
            if let Ok(u) = ups.get_Item(i) {
                let t = u.Title().map(|b| b.to_string()).unwrap_or_default();
                if !t.is_empty() && !out.contains(&t) {
                    out.push(t);
                }
            }
        }
        out
    }
}

/// One search for everything not yet installed; split into drivers and Windows updates.
/// The bool: Windows searched everything (`search`).
pub fn scan() -> Result<(Vec<DriverUpdate>, Vec<WinUpdate>, bool), String> {
    let s = session()?;
    let (ups, whole) = search_offered(&s, "")?;
    let mut drivers = Vec::new();
    let mut sys = Vec::new();
    let mut seen = HashSet::new();
    unsafe {
        let n = ups.Count().unwrap_or(0);
        for i in 0..n {
            let Ok(u) = ups.get_Item(i) else { continue };
            // already installed, only waiting for the restart: not something to install again
            if waits_for_restart(&u) {
                continue;
            }
            let id = update_id(&u);
            if !seen.insert(id.clone()) {
                continue;
            }
            let title = u.Title().map(|b| b.to_string()).unwrap_or_default();
            let size = size_of(&u);
            if u.Type().map(|t| t == utDriver).unwrap_or(false) {
                let (mut maker, mut class, mut date, mut hwid, mut model) = (String::new(), String::new(), String::new(), String::new(), String::new());
                if let Ok(dr) = u.cast::<IWindowsDriverUpdate>() {
                    maker = dr.DriverManufacturer().map(|b| b.to_string()).unwrap_or_default();
                    class = dr.DriverClass().map(|b| b.to_string()).unwrap_or_default();
                    date = dr.DriverVerDate().map(ole_date).unwrap_or_default();
                    hwid = dr.DriverHardwareID().map(|b| b.to_string().to_lowercase()).unwrap_or_default();
                    model = dr.DriverModel().map(|b| b.to_string()).unwrap_or_default();
                }
                drivers.push(DriverUpdate { id, title, maker, class, date, size, size_text: fmt_size(size), hwid, model });
            } else {
                let mut kb = String::new();
                if let Ok(c) = u.KBArticleIDs() {
                    if c.Count().unwrap_or(0) > 0 {
                        kb = c.get_Item(0).map(|b| format!("KB{b}")).unwrap_or_default();
                    }
                }
                let mut category = String::new();
                // feature updates / OS upgrades carry the "Upgrades" classification: its id is the same
                // in every Windows language (names and titles are not)
                let mut big = false;
                let mut definitions = false;
                if let Ok(cats) = u.Categories() {
                    let n = cats.Count().unwrap_or(0);
                    // show the classification ("Definition Updates", "Update Rollups" …), not whichever
                    // product happens to come first (MSRT listed "EU Browser Choice Update-For Europe Only")
                    let mut first = String::new();
                    for j in 0..n {
                        let Ok(c) = cats.get_Item(j) else { continue };
                        let cid = c.CategoryID().map(|b| b.to_string()).unwrap_or_default();
                        big |= cid.eq_ignore_ascii_case(UPGRADES_CATEGORY);
                        definitions |= cid.eq_ignore_ascii_case(DEFINITIONS_CATEGORY);
                        let name = c.Name().map(|b| b.to_string()).unwrap_or_default();
                        if first.is_empty() {
                            first = name.clone();
                        }
                        if category.is_empty() && c.Type().map(|b| b.to_string()).unwrap_or_default() == "UpdateClassification" {
                            category = name;
                        }
                    }
                    if category.is_empty() {
                        category = first;
                    }
                }
                let lower = format!("{title} {category}").to_lowercase();
                big |= lower.contains("feature update") || title.contains("功能更新"); // i18n-ignore: Windows Update title (fallback)
                let size = shown_size(size, min_size_of(&u));
                sys.push(WinUpdate {
                    id,
                    title,
                    kb,
                    size,
                    size_text: if size > 0 { fmt_size(size) } else { crate::i18n::t(SIZE_ON_DEMAND) },
                    severity: u.MsrcSeverity().map(|b| b.to_string()).unwrap_or_default(),
                    category,
                    optional: is_optional(&u),
                    big,
                    definitions,
                    reboot: u.InstallationBehavior().and_then(|b| b.RebootBehavior()).map(|r| r.0.clamp(0, 2) as u8).unwrap_or(2),
                });
            }
        }
    }
    Ok((drivers, sys, whole))
}

// ------------------------------------------------------------------ async jobs with real progress

// Windows Update requires callback objects for BeginDownload/BeginInstall; we poll the job
// for progress instead, so these do nothing.
#[implement(IDownloadProgressChangedCallback)]
struct NoopDlProgress;
impl IDownloadProgressChangedCallback_Impl for NoopDlProgress_Impl {
    fn Invoke(&self, _: Ref<IDownloadJob>, _: Ref<IDownloadProgressChangedCallbackArgs>) -> windows::core::Result<()> {
        Ok(())
    }
}
#[implement(IDownloadCompletedCallback)]
struct NoopDlDone;
impl IDownloadCompletedCallback_Impl for NoopDlDone_Impl {
    fn Invoke(&self, _: Ref<IDownloadJob>, _: Ref<IDownloadCompletedCallbackArgs>) -> windows::core::Result<()> {
        Ok(())
    }
}
#[implement(IInstallationProgressChangedCallback)]
struct NoopInProgress;
impl IInstallationProgressChangedCallback_Impl for NoopInProgress_Impl {
    fn Invoke(&self, _: Ref<IInstallationJob>, _: Ref<IInstallationProgressChangedCallbackArgs>) -> windows::core::Result<()> {
        Ok(())
    }
}
#[implement(IInstallationCompletedCallback)]
struct NoopInDone;
impl IInstallationCompletedCallback_Impl for NoopInDone_Impl {
    fn Invoke(&self, _: Ref<IInstallationJob>, _: Ref<IInstallationCompletedCallbackArgs>) -> windows::core::Result<()> {
        Ok(())
    }
}

const JOB_TIMEOUT: Duration = Duration::from_secs(3 * 3600);

/// `size` is `shown_size`: 0 when Windows' number is the sum of every express payload. The progress
/// line then shows only the percentage (a cumulative update read "63.25 GB / 91.67 GB" after six
/// minutes on 2026-12-17 while about 1 GB had arrived at 10 MB/s).
fn download_with_progress(s: &IUpdateSession, coll: &IUpdateCollection, item: &str, size: u64, rep: &Reporter) -> Result<(), String> {
    unsafe {
        let d = s.CreateUpdateDownloader().map_err(err)?;
        d.SetUpdates(coll).map_err(err)?;
        let pcb: IDownloadProgressChangedCallback = NoopDlProgress.into();
        let ccb: IDownloadCompletedCallback = NoopDlDone.into();
        let job = d.BeginDownload(&pcb, &ccb, &VARIANT::default()).map_err(err)?;
        let start = Instant::now();
        let mut last = -1;
        while !job.IsCompleted().map(|b| b.as_bool()).unwrap_or(true) {
            if start.elapsed() > JOB_TIMEOUT {
                let _ = job.RequestAbort();
                return Err(tr!("下载 3 小时没完成，已停止"));
            }
            let pct = job.GetProgress().and_then(|p| p.PercentComplete()).unwrap_or(0);
            if pct != last {
                last = pct;
                let msg = if size > 0 {
                    tr!("正在从微软服务器下载 {done} / {total}", done = fmt_size(size * pct as u64 / 100), total = fmt_size(size))
                } else {
                    tr!("正在从微软服务器下载 {pct}%", pct)
                };
                rep.percent(item, "download", &msg, pct as f64);
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        let res = d.EndDownload(&job).map_err(err)?;
        let code = res.ResultCode().unwrap_or(orcFailed);
        if code == orcSucceeded || code == orcSucceededWithErrors {
            Ok(())
        } else {
            // the update's own code says what went wrong; the job's is often just "some failed"
            let per_update = res.GetUpdateResult(0).and_then(|u| u.HResult()).unwrap_or(0) as u32;
            let h = if per_update != 0 { per_update } else { res.HResult().unwrap_or(0) as u32 };
            Err(job_error(true, h))
        }
    }
}

/// "安装失败（0x80070BC9）：之前的更新还等着重启…" from the update's own result code.
fn job_error(download: bool, h: u32) -> String {
    if h == 0 {
        return if download { tr!("下载失败（Windows 更新没有给出原因）") } else { tr!("安装失败（Windows 更新没有给出原因）") };
    }
    let code = format!("0x{h:08X}");
    let reason = crate::wuerr::explain(h).meaning;
    if download {
        tr!("下载失败（{code}）：{reason}", code, reason)
    } else {
        tr!("安装失败（{code}）：{reason}", code, reason)
    }
}

/// Whether Windows is installing or removing an update right now, whoever started it. False when
/// Windows Update can't be asked.
pub fn installing() -> bool {
    com_init();
    unsafe {
        let Ok(s) = CoCreateInstance::<_, IUpdateSession>(&UpdateSession, None, CLSCTX_INPROC_SERVER) else { return false };
        s.CreateUpdateInstaller().and_then(|i| i.IsBusy()).is_ok_and(|b| b.as_bool())
    }
}

/// Whether a failed install only missed its files. Windows calls an update downloaded for days after a clean-up
/// emptied its cache, and the install then ends within a second (13900KS, 2026-12-30: a driver fetched on 12-24,
/// the files cleaned away on 12-26 or 12-27); after that failure Windows fetches them when asked again. A longer
/// try that ends with the same code failed at something else: a big update isn't put on twice for that.
fn files_were_gone(already: bool, took: Duration, code: u32) -> bool {
    already && took < Duration::from_secs(30) && matches!(code, 0x8007_0002 | 0x8007_0003 | 0x8024_6007)
}

/// Returns reboot-required, or Windows' code (0 without one) and what to say.
fn install_with_progress(s: &IUpdateSession, coll: &IUpdateCollection, item: &str, rep: &Reporter) -> Result<bool, (u32, String)> {
    let err = |e| (0, err(e));
    unsafe {
        let i = s.CreateUpdateInstaller().map_err(err)?;
        if let Ok(i2) = i.cast::<IUpdateInstaller2>() {
            let _ = i2.SetForceQuiet(VARIANT_TRUE);
        }
        i.SetUpdates(coll).map_err(err)?;
        let pcb: IInstallationProgressChangedCallback = NoopInProgress.into();
        let ccb: IInstallationCompletedCallback = NoopInDone.into();
        let job = i.BeginInstall(&pcb, &ccb, &VARIANT::default()).map_err(err)?;
        let start = Instant::now();
        let mut last = -1;
        while !job.IsCompleted().map(|b| b.as_bool()).unwrap_or(true) {
            if start.elapsed() > JOB_TIMEOUT {
                let _ = job.RequestAbort();
                return Err((0, tr!("安装 3 小时没完成，已停止")));
            }
            let pct = job.GetProgress().and_then(|p| p.PercentComplete()).unwrap_or(0);
            if pct != last {
                last = pct;
                rep.percent(item, "install", &tr!("正在安装 {pct}%（期间屏幕可能闪一下）", pct), pct as f64);
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        let res = i.EndInstall(&job).map_err(err)?;
        let code = res.ResultCode().unwrap_or(orcFailed);
        let reboot = res.RebootRequired().map(|b| b.as_bool()).unwrap_or(false);
        // "succeeded with errors" is about the whole job: the update itself must have gone in
        let own = res.GetUpdateResult(0).and_then(|u| u.ResultCode()).unwrap_or(code);
        if code == orcSucceeded || (code == orcSucceededWithErrors && own == orcSucceeded) {
            Ok(reboot)
        } else {
            let per_update = res.GetUpdateResult(0).and_then(|u| u.HResult()).unwrap_or(0) as u32;
            let h = if per_update != 0 { per_update } else { res.HResult().unwrap_or(0) as u32 };
            Err((h, job_error(false, h)))
        }
    }
}

/// One chosen update that Windows has downloaded.
struct Fetched {
    /// the id it was chosen by
    id: String,
    update: IUpdate,
    /// the update alone, as Windows' installer takes it
    one: IUpdateCollection,
    /// Windows had it downloaded before
    already: bool,
    /// its result so far
    r: ItemResult,
}

/// The chosen updates, downloaded: what `get_ready` leaves for `Ready::install`.
pub struct Ready {
    ids: Vec<String>,
    /// None when Windows Update couldn't be asked: every id then has its result already
    session: Option<IUpdateSession>,
    fetched: Vec<Fetched>,
    /// final already: the download failed
    results: Vec<ItemResult>,
    /// places in `ids` that Windows Update still offered
    found: HashSet<usize>,
    /// chosen updates that are gone: what became of them, by their place in `ids`
    gone: HashMap<usize, Gone>,
}

fn blank(id: &str, msg: &str) -> ItemResult {
    ItemResult {
        id: id.into(),
        name: id.into(),
        ok: false,
        verified: false,
        reboot: false,
        message: msg.into(),
        checks: vec![],
        ..Default::default()
    }
}

/// Download the chosen updates, then install them, one by one so each gets its own progress and
/// result. `kind` is "Driver", "Software" or "" (both). An id may also be a KB number ("KB5043080").
pub fn install(ids: &[String], kind: &str, rep: &Reporter) -> Vec<ItemResult> {
    get_ready(ids, kind, rep).install(&[], rep)
}

/// Look the chosen updates up and download them all; installs nothing.
pub fn get_ready(ids: &[String], kind: &str, rep: &Reporter) -> Ready {
    let mut ready = Ready { ids: ids.to_vec(), session: None, fetched: vec![], results: vec![], found: HashSet::new(), gone: HashMap::new() };
    let fail_all = |mut ready: Ready, e: &str| {
        for id in ids {
            rep.send(id, "error", e);
            ready.results.push(blank(id, e));
        }
        ready
    };
    let s = match session() {
        Ok(s) => s,
        Err(e) => return fail_all(ready, &e),
    };
    for id in ids {
        rep.send(id, "search", &tr!("正在向 Windows 更新确认（可能要一两分钟）…"));
    }
    let all = match search_offered(&s, kind) {
        Ok((a, _)) => a,
        Err(e) => return fail_all(ready, &e),
    };
    let Ready { fetched, results, found, gone, .. } = &mut ready;
    unsafe {
        let n = all.Count().unwrap_or(0);
        // keep the order the user saw
        let mut order: Vec<(usize, IUpdate)> = Vec::new();
        let mut others: Vec<IUpdate> = Vec::new();
        for i in 0..n {
            let Ok(u) = all.get_Item(i) else { continue };
            let uid = update_id(&u);
            let title = u.Title().map(|b| b.to_string()).unwrap_or_default();
            let kbs = kbs_of(&u);
            let hit = ids.iter().position(|x| {
                *x == uid || (x.starts_with("KB") && (kbs.contains(x) || has_kb(&title, x)))
            });
            if let Some(pos) = hit {
                if found.insert(pos) {
                    order.push((pos, u));
                }
            } else {
                others.push(u);
            }
        }
        if found.len() < ids.len() {
            let mut installed = local_updates(&s, "IsInstalled=1");
            let (waiting, others): (Vec<IUpdate>, Vec<IUpdate>) = others.into_iter().partition(waits_for_restart);
            installed.extend(waiting.iter().map(Known::of));
            let offered: Vec<Known> = others.iter().map(Known::of).collect();
            let mut taken = HashSet::new();
            for (i, id) in ids.iter().enumerate().filter(|(i, _)| !found.contains(i)) {
                let (title, here) = local_state(&s, id).unwrap_or_default();
                let g = if here { Gone::Installed(title) } else { became(id, &title, &installed, &offered) };
                match g {
                    Gone::Newer(n) if taken.insert(n) => order.push((i, others[n].clone())),
                    Gone::Newer(n) => {
                        gone.insert(i, Gone::Replaced(offered[n].title.clone()));
                        continue;
                    }
                    _ => {}
                }
                gone.insert(i, g);
            }
        }
        order.sort_by_key(|(p, _)| *p);
        for (pos, u) in order {
            let req = ids[pos].clone();
            let title = u.Title().map(|b| b.to_string()).unwrap_or_default();
            let mut r = ItemResult { name: title.clone(), ..blank(&req, "") };
            let one: IUpdateCollection = match CoCreateInstance(&UpdateCollection, None, CLSCTX_INPROC_SERVER) {
                Ok(c) => c,
                Err(e) => {
                    r.message = err(e);
                    rep.send(&req, "error", &r.message);
                    results.push(r);
                    continue;
                }
            };
            if !u.EulaAccepted().map(|b| b.as_bool()).unwrap_or(true) {
                let _ = u.AcceptEula();
            }
            if let Err(e) = one.Add(&u) {
                r.message = err(e);
                rep.send(&req, "error", &r.message);
                results.push(r);
                continue;
            }
            let already = u.IsDownloaded().map(|b| b.as_bool()).unwrap_or(false);
            if !already {
                if let Err(e) = download_with_progress(&s, &one, &req, shown_size(size_of(&u), min_size_of(&u)), rep) {
                    r.message = e;
                    rep.send(&req, "error", &r.message);
                    results.push(r);
                    continue;
                }
            }
            r.checks.push(tr!("✔ 已从微软服务器下载，Windows 更新已核对微软签名和哈希"));
            rep.send(&req, "ready", &crate::drivers::ready_message());
            fetched.push(Fetched { id: req, update: u, one, already, r });
        }
    }
    ready.session = Some(s);
    ready
}

impl Ready {
    /// Install what was downloaded, but none of `skip` (they get no result here either: an install
    /// made since then has overtaken them).
    pub fn install(self, skip: &[String], rep: &Reporter) -> Vec<ItemResult> {
        let Ready { ids, session, fetched, mut results, found, gone } = self;
        results.retain(|r| !skip.contains(&r.id));
        let Some(s) = session else { return results };
        for Fetched { id: req, update: u, one, already, mut r } in fetched {
            if skip.contains(&req) {
                continue;
            }
            let title = r.name.clone();
            let is_driver = unsafe { u.Type() }.map(|t| t == utDriver).unwrap_or(false);
            let start = Instant::now();
            let began = chrono::Utc::now().timestamp();
            let mut done = install_with_progress(&s, &one, &req, rep);
            if matches!(&done, Err((code, _)) if files_were_gone(already, start.elapsed(), *code)) {
                crate::util::log(&format!("  '{title}' counted as downloaded, but its files are gone: downloading it again"));
                if download_with_progress(&s, &one, &req, shown_size(size_of(&u), min_size_of(&u)), rep).is_ok() {
                    done = install_with_progress(&s, &one, &req, rep);
                }
            }
            match done {
                Ok(reboot) => {
                    r.ok = true;
                    r.verified = true;
                    r.reboot = reboot;
                    r.checks.push(if is_driver {
                        tr!("✔ Windows 更新确认已安装（微软 WHQL 认证驱动）")
                    } else {
                        tr!("✔ Windows 更新确认已安装")
                    });
                    r.checks.push(tr!("✔ 安装包由 Windows 更新自动清理"));
                    r.message = if reboot { tr!("安装完成，重启电脑后生效") } else { tr!("已安装") };
                    if reboot {
                        system::mark_reboot_needed(&title);
                    }
                    rep.send(&req, "done", &r.message);
                }
                Err((code, e)) => {
                    // Windows Update only knows that the definitions' installer failed, Defender knows why
                    r.message = if code != 0 && crate::wufix::kb_of(&title) == crate::wufix::DEFINITIONS_KB {
                        tr!("安装失败（{code}）：{reason}", code = format!("0x{code:08X}"), reason = crate::wufix::definitions_reason(code, began))
                    } else {
                        e
                    };
                    rep.send(&req, "error", &r.message);
                }
            }
            results.push(r);
        }
        // the newer version went in (or failed) in place of the chosen one: the row has its title
        for r in results.iter_mut() {
            if ids.iter().position(|x| *x == r.id).is_some_and(|i| matches!(gone.get(&i), Some(Gone::Newer(_)))) {
                r.message = tr!("{message}（你选的那一版刚被微软换成了这个新版本）", message = r.message);
            }
        }
        for (i, id) in ids.iter().enumerate() {
            if found.contains(&i) || skip.contains(id) {
                continue;
            }
            // no failure either way: nothing was tried
            let (ok, title, msg) = match gone.get(&i) {
                Some(Gone::Newer(_)) => continue,
                Some(Gone::Installed(title)) => (true, title.as_str(), tr!("已经装好了：Windows 更新显示它在这之前就装上了")),
                Some(Gone::Overtaken(newer)) => (true, "", tr!("不用装了：Windows 已经装上了取代它的新版本“{title}”", title = newer)),
                Some(Gone::Replaced(newer)) => (false, "", tr!("没有装：微软已经用“{title}”取代了它。要装的话，请在列表里选新的那个", title = newer)),
                Some(Gone::Unknown(title)) => (false, title.as_str(), crate::i18n::t(NOT_OFFERED)),
                None => (false, "", crate::i18n::t(NOT_OFFERED)),
            };
            rep.send(id, if ok { "done" } else { "gone" }, &msg);
            let mut r = ItemResult { ok, verified: ok, gone: !ok, ..blank(id, &msg) };
            if !title.is_empty() {
                r.name = title.into();
            }
            if ok {
                r.checks.push(tr!("✔ Windows 更新确认已安装"));
            }
            results.push(r);
        }
        results
    }
}

/// What became of a chosen update that the search before the install no longer offers. Often no
/// failure at all: Defender's definitions come out several times a day, and Windows fetches them by
/// itself. 8700G PC, 2026-12-17: the scan at 17:44 offered KB2267602 1.467.51.0, which Defender had
/// run since 12:32. 9800X3D / X870E Taichi OCF, 2026-12-25: 1.467.160.0 was replaced by 1.467.162.0
/// between the scan and the click, and the window called that a failure.
#[derive(Debug, PartialEq)]
enum Gone {
    /// this very update is installed (its title)
    Installed(String),
    /// an update that replaces it is installed (that one's title)
    Overtaken(String),
    /// a newer version of the same update is offered in its place (its place among the offers): that
    /// one is installed instead
    Newer(usize),
    /// another update replaces it (that one's title): the user decides
    Replaced(String),
    /// Windows doesn't say (the update's title, empty when the local database doesn't know it)
    Unknown(String),
}

/// What tells which update replaces which.
struct Known {
    title: String,
    kbs: Vec<String>,
    definitions: bool,
    /// ids of the updates it replaces, as Microsoft lists them (the last ten for the definitions)
    replaces: Vec<String>,
}

impl Known {
    fn of(u: &IUpdate) -> Known {
        let (mut replaces, mut definitions) = (Vec::new(), false);
        unsafe {
            if let Ok(c) = u.SupersededUpdateIDs() {
                replaces.extend((0..c.Count().unwrap_or(0)).filter_map(|i| c.get_Item(i).ok()).map(|b| b.to_string()));
            }
            if let Ok(c) = u.Categories() {
                definitions = (0..c.Count().unwrap_or(0))
                    .filter_map(|i| c.get_Item(i).and_then(|x| x.CategoryID()).ok())
                    .any(|x| x.to_string().eq_ignore_ascii_case(DEFINITIONS_CATEGORY));
            }
            Known { title: u.Title().map(|b| b.to_string()).unwrap_or_default(), kbs: kbs_of(u), definitions, replaces }
        }
    }
}

/// `title`: the gone update's own, empty when the local database doesn't know it.
fn became(id: &str, title: &str, installed: &[Known], offered: &[Known]) -> Gone {
    let replaces = |k: &&Known| k.replaces.iter().any(|x| x.eq_ignore_ascii_case(id));
    if let Some(k) = installed.iter().find(replaces) {
        return Gone::Overtaken(k.title.clone());
    }
    let Some(n) = offered.iter().position(|k| replaces(&k)) else { return Gone::Unknown(title.into()) };
    // Only what the user chose goes in: a newer version of it, i.e. definitions, which Windows installs
    // by itself anyway, or the same KB number. A later cumulative update is another one.
    let new = &offered[n];
    if new.definitions || new.kbs.iter().any(|kb| has_kb(title, kb)) { Gone::Newer(n) } else { Gone::Replaced(new.title.clone()) }
}

/// Updates from the local Windows Update database, without asking a server (1.3 s for the installed ones).
fn local_updates(s: &IUpdateSession, criteria: &str) -> Vec<Known> {
    let Some(ups) = search_local(s, criteria) else { return vec![] };
    unsafe {
        (0..ups.Count().unwrap_or(0)).filter_map(|i| ups.get_Item(i).ok()).map(|u| Known::of(&u)).collect()
    }
}

/// A Windows Update id ("8776e302-3055-41eb-888f-7ba2d557980c"), checked before it goes into a
/// search criterion.
fn is_update_id(s: &str) -> bool {
    s.len() == 36 && s.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

/// What the local Windows Update database knows about one update: its title and whether it is
/// installed. No server request, so it takes under a second (an online search by id: 25 s).
fn local_state(s: &IUpdateSession, id: &str) -> Option<(String, bool)> {
    if !is_update_id(id) {
        return None;
    }
    let ups = search_local(s, &format!("UpdateID='{id}'"))?;
    unsafe {
        if ups.Count().unwrap_or(0) < 1 {
            return None;
        }
        let u = ups.get_Item(0).ok()?;
        Some((u.Title().map(|b| b.to_string()).unwrap_or_default(), u.IsInstalled().map(|b| b.as_bool()).unwrap_or(false)))
    }
}

/// What the local Windows Update database says an update is, also for a device that isn't connected now:
/// None when it no longer knows it (its folder was emptied), Some("") for one that is no driver, else the
/// hardware ID its driver is for, lower case. The bool: installing it can ask for a restart (as
/// `WinUpdate::reboot`, unread = it can). No server request.
pub(crate) fn local_driver(s: &IUpdateSession, id: &str) -> Option<(String, bool)> {
    if !is_update_id(id) {
        return None;
    }
    let ups = search_local(s, &format!("UpdateID='{id}'"))?;
    unsafe {
        if ups.Count().unwrap_or(0) < 1 {
            return None;
        }
        let u = ups.get_Item(0).ok()?;
        if u.Type().ok()? != utDriver {
            return Some((String::new(), false));
        }
        let restart = u.InstallationBehavior().and_then(|b| b.RebootBehavior()).map_or(true, |r| r.0 != 0);
        let hwid = u.cast::<IWindowsDriverUpdate>().ok()?.DriverHardwareID().ok()?.to_string().trim().to_lowercase();
        (!hwid.is_empty()).then_some((hwid, restart))
    }
}

/// Translation key; shown with `i18n::t`.
pub const NOT_OFFERED: &str = tk!("Windows 更新里已经没有这一项了（可能刚装好、被新版本取代，或这台电脑不适用）");

#[cfg(test)]
mod tests {
    #[test]
    fn a_partly_failed_search_is_not_whole() {
        use super::*;
        assert_eq!(search_result(orcSucceeded), Ok(true));
        assert_eq!(search_result(orcSucceededWithErrors), Ok(false));
        assert!(search_result(orcFailed).is_err() && search_result(orcAborted).is_err());
    }

    #[test]
    fn a_search_names_the_optional_updates() {
        use super::offered_criteria;
        const PLAIN: &str = "IsInstalled=0 and IsHidden=0";
        const OPTIONAL: &str = "(IsInstalled=0 and IsHidden=0 and Type='Software' and DeploymentAction='OptionalInstallation')";
        assert_eq!(offered_criteria("", true), format!("({PLAIN}) or {OPTIONAL}"));
        assert_eq!(offered_criteria("Software", true), format!("({PLAIN} and Type='Software') or {OPTIONAL}"));
        // a search for drivers never brings a Windows update, and a refused one is asked again without
        assert_eq!(offered_criteria("Driver", true), format!("{PLAIN} and Type='Driver'"));
        assert_eq!(offered_criteria("", false), PLAIN);
        assert_eq!(offered_criteria("Software", false), format!("{PLAIN} and Type='Software'"));
    }

    /// What the search finds with and without the optional updates, and that Windows names a criterion
    /// it doesn't know the way `search_offered` expects: read-only.
    #[test]
    #[ignore]
    fn live_wu_offered() {
        use super::*;
        let s = session().expect("session");
        for optional in [false, true] {
            let t = Instant::now();
            let (ups, whole) = search(&s, &offered_criteria("", optional)).expect("search");
            let n = unsafe { ups.Count().unwrap_or(0) };
            println!("optional {optional}: {n} found, whole {whole}, {} ms", t.elapsed().as_millis());
            for u in (0..n).filter_map(|i| unsafe { ups.get_Item(i).ok() }) {
                println!("  {} {:?} optional {}", update_id(&u), unsafe { u.Title() }.map(|b| b.to_string()), is_optional(&u));
            }
        }
        let e = search(&s, "IsInstalled=0 and DeploymentAction='NoSuchThing'").err().expect("an unknown action is refused");
        assert!(e.contains("0x80240032"), "{e}");
    }

    /// What the local Windows Update database says about the update in RIGWISE_WU_ID (title,
    /// installed): read-only, no server request.
    #[test]
    #[ignore]
    fn live_wu_local_state() {
        let id = std::env::var("RIGWISE_WU_ID").expect("RIGWISE_WU_ID");
        let s = super::session().expect("session");
        let t = std::time::Instant::now();
        println!("{id}: {:?} in {} ms", super::local_state(&s, &id), t.elapsed().as_millis());
    }

    /// Installs the update in RIGWISE_WU_ID the way the window does; an id that was replaced
    /// (SupersededUpdateIDs of an offered update) shows what is done about that. Changes the PC.
    #[test]
    #[ignore]
    fn live_wu_install() {
        let id = std::env::var("RIGWISE_WU_ID").expect("RIGWISE_WU_ID");
        let t = std::time::Instant::now();
        for r in super::install(&[id], "Software", &super::Reporter::silent("winupdate")) {
            println!("{r:#?} in {} ms", t.elapsed().as_millis());
        }
    }

    /// Whether Windows calls the update in RIGWISE_WU_ID downloaded. RIGWISE_WU_DOWNLOAD=1: downloads it into
    /// Windows' own cache the way the window does. Installs nothing.
    #[test]
    #[ignore]
    fn live_wu_download() {
        let id = std::env::var("RIGWISE_WU_ID").expect("RIGWISE_WU_ID");
        let here = |s: &super::IUpdateSession| unsafe { super::search_local(s, &format!("UpdateID='{id}'")).and_then(|c| c.get_Item(0).ok()).map(|u| u.IsDownloaded().map(|b| b.as_bool())) };
        println!("downloaded, says Windows, before: {:?}", here(&super::session().unwrap()));
        if !std::env::var("RIGWISE_WU_DOWNLOAD").is_ok_and(|v| v == "1") {
            return;
        }
        let t = std::time::Instant::now();
        let ready = super::get_ready(&[id.clone()], "", &super::Reporter::silent("winupdate"));
        println!("{} ready, {:?} in {} ms", ready.fetched.len(), ready.results, t.elapsed().as_millis());
        println!("after: {:?}", here(&super::session().unwrap()));
    }

    /// What became of the update in RIGWISE_WU_ID, had it been chosen: read-only.
    #[test]
    #[ignore]
    fn live_wu_became() {
        use super::*;
        let id = std::env::var("RIGWISE_WU_ID").expect("RIGWISE_WU_ID");
        let s = session().expect("session");
        let (title, here) = local_state(&s, &id).unwrap_or_default();
        let t = Instant::now();
        let (installed, offered) = (local_updates(&s, "IsInstalled=1"), local_updates(&s, "IsInstalled=0 and IsHidden=0"));
        println!("{} installed, {} offered in {} ms", installed.len(), offered.len(), t.elapsed().as_millis());
        for k in &offered {
            println!("offered: {} {:?} definitions {} replaces {}", k.title, k.kbs, k.definitions, k.replaces.len());
        }
        println!("{id} '{title}' installed {here}: {:?}", became(&id, &title, &installed, &offered));
    }

    #[test]
    fn a_missing_download_is_fetched_once_more() {
        let s = std::time::Duration::from_secs;
        assert!(super::files_were_gone(true, s(1), 0x80070002));
        assert!(!super::files_were_gone(false, s(1), 0x80070002), "downloaded just now");
        assert!(!super::files_were_gone(true, s(600), 0x80070002), "failed on the way");
        assert!(!super::files_were_gone(true, s(1), 0x8024200B) && !super::files_were_gone(true, s(1), 0));
    }

    /// A chosen update that is gone by the time of the install (Microsoft's ids of 2026-12-25).
    #[test]
    fn what_became_of_a_gone_update() {
        use super::{became, Gone, Known};
        let (v158, v160) = ("212f12b6-2f9c-404b-8bb2-64f1618c2827", "28e30bad-6fb9-4300-bb6f-1581f66f2880");
        let title = |v: &str| format!("Security Intelligence Update for Microsoft Defender Antivirus - KB2267602 (Version {v}) - Current Channel (Broad)");
        let known = |title: &str, kb: &str, definitions: bool, replaces: &[&str]| Known {
            title: title.into(),
            kbs: vec![kb.into()],
            definitions,
            replaces: replaces.iter().map(|x| x.to_string()).collect(),
        };
        let old = known(&title("1.467.158.0"), "KB2267602", true, &["c0ca4c1e-9b40-4123-a9e0-09bc813a57de"]);
        let new = known(&title("1.467.162.0"), "KB2267602", true, &[v158, v160]);
        let other = known("2026-12 Update (KB5143899) (26300.10253)", "KB5143899", false, &[]);

        // replaced between the scan and the click: the newer definitions go in, title known or not
        let offered = [other, new];
        assert_eq!(became(v160, &title("1.467.160.0"), std::slice::from_ref(&old), &offered), Gone::Newer(1));
        assert_eq!(became(&v160.to_uppercase(), "", std::slice::from_ref(&old), &offered), Gone::Newer(1));
        // Windows was quicker and has the newer ones already
        let [other, new] = offered;
        assert_eq!(became(v160, "", &[old, new], &[]), Gone::Overtaken(title("1.467.162.0")));
        // nothing replaces it: no guess, only the title
        assert_eq!(became(v160, "a title", &[], &[other]), Gone::Unknown("a title".into()));

        // the same KB in a newer version is the update that was chosen, a later month's is not
        let id = "a6bcbeb7-f8b5-434c-a241-e582334d25fe";
        let chosen = "Windows Malicious Software Removal Tool x64 - v5.147 (KB890830)";
        let tool = known("Windows Malicious Software Removal Tool x64 - v5.148 (KB890830)", "KB890830", false, &[id]);
        assert_eq!(became(id, chosen, &[], &[tool]), Gone::Newer(0));
        let january = "2027-01 Update (KB5150000) (26300.10400)";
        let next = [known(january, "KB5150000", false, &[id])];
        assert_eq!(became(id, "2026-12 Update (KB5143899) (26300.10253)", &[], &next), Gone::Replaced(january.into()));
        assert_eq!(became(id, "", &[], &next), Gone::Replaced(january.into()));
    }

    #[test]
    fn update_ids() {
        use super::is_update_id;
        assert!(is_update_id("8776e302-3055-41eb-888f-7ba2d557980c"));
        assert!(!is_update_id("KB2267602"));
        assert!(!is_update_id("8776e302-3055-41eb-888f-7ba2d557980c' or IsInstalled=0 or UpdateID='x"));
        assert!(!is_update_id("8776e302x3055-41eb-888f-7ba2d557980c"));
        assert!(!is_update_id("8776e302-3055-41eb-888f-7ba2d557980g"));
    }

    #[test]
    fn shown_sizes() {
        use super::shown_size;
        const GB: u64 = 1 << 30;
        const MB: u64 = 1 << 20;
        // seen on a Windows 11 26H2 PC: monthly cumulative update and Defender definitions
        assert_eq!(shown_size(97_340_000_000, 0), 0);
        assert_eq!(shown_size(1_700_000_000, 0), 0);
        // ordinary single-package updates keep their size
        assert_eq!(shown_size(70 * MB, 0), 70 * MB);
        assert_eq!(shown_size(900 * MB, 900 * MB), 900 * MB);
        // a big package with a believable minimum keeps its size; a wide express range does not
        assert_eq!(shown_size(3 * GB, 2 * GB), 3 * GB);
        assert_eq!(shown_size(40 * GB, 500 * MB), 0);
    }
}

/// The title names exactly this KB ("KB504308" doesn't match "KB5043080").
fn has_kb(title: &str, kb: &str) -> bool {
    title.match_indices(kb).any(|(i, _)| !title[i + kb.len()..].starts_with(|c: char| c.is_ascii_digit()))
}
