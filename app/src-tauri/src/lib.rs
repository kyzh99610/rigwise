//! RigWise — software updater, driver updater, junk cleaner and registry cleaner for Windows.

#[macro_use]
mod i18n;
mod crashlog;
mod startup_guard;
mod tray;
mod instance;
mod elevation;
mod apps;
mod armoury;
mod cleanup;
mod disk;
mod drivers;
mod devrestart;
mod intelcat;
mod amddrv;
mod vendortools;
mod office;
mod progress;
mod conpty;
mod registry;
mod settings;
mod system;
mod util;
mod verify;
mod trust;
mod updater;
mod usbnvme;
mod repair;
mod wu;
mod wuerr;
mod wufix;
mod yaml;
mod hw;
mod igcl;
mod imaging;
mod nvml;
mod nvapi;
mod gddr;
mod nvasic;
mod adlx;
mod accel;
mod display;
mod pdh;
mod portable;
mod power;
mod regf;
mod rescue;
mod rescue_ui;
mod clock;
mod procs;
mod sensors;
mod sharedmem;
mod space;
mod startup;
mod storeapps;
mod storestart;
mod debloat;
mod bench;
mod stress;
mod memgentle;
mod tips;
mod ring0;
mod msr;
mod spd;
mod ssdfw;
mod memtiming;
mod superio;
mod asusfan;
mod gbtfan;
mod smu;
mod guide;
mod razer;
mod uninstall;
mod catdrv;
mod drvstore;
mod bios;
mod whea;
mod winget_exe;
mod pcie;
mod battery;
mod blockers;
mod gpudb;
mod gpuids;
mod gpuz;
mod known;
mod crashfiles;
mod leftovers;
mod orphans;
mod oldgpu;
mod oldboard;
mod lighting;
mod feedback;
mod defender;
mod undel_fat;
mod undel_ntfs;
mod undel_kinds;
mod undel_parts;
mod undel_raw;
mod moving;
mod undelete;
mod wipe;

use serde::Serialize;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, State};

use progress::Reporter;

#[derive(Default)]
struct AppState {
    apps: Arc<Mutex<apps::AppScan>>,
    drivers: Arc<Mutex<drivers::DriverScan>>,
    catalog: Arc<Mutex<catdrv::CatalogScan>>,
    registry: Arc<Mutex<Vec<registry::RegIssue>>>,
    busy: Arc<Mutex<Option<String>>>,
    /// 一起处理 rests between two of its steps while the lists are read again: its name and since when
    rest: Mutex<Option<(String, std::time::Instant)>>,
}

impl AppState {
    /// The job that a restart or quitting would cut off: the one that runs, or 一起处理 between two steps.
    /// The page gives a rescan five minutes, so a rest that lasts longer belongs to a page that is gone.
    fn in_the_way(&self) -> Option<String> {
        let job = self.busy.lock().ok().and_then(|b| b.clone());
        job.or_else(|| self.rest.lock().ok().and_then(|r| r.as_ref().filter(|(_, at)| at.elapsed().as_secs() < 600).map(|(what, _)| what.clone())))
    }
}

/// Only one install/clean job at a time. Released automatically when dropped.
struct BusyGuard(Arc<Mutex<Option<String>>>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        if let Ok(mut b) = self.0.lock() {
            *b = None;
        }
    }
}

/// `what` names the job for "正在{cur}，请等它完成再操作" (already translated).
fn begin(state: &AppState, what: String) -> Result<BusyGuard, String> {
    let mut b = state.busy.lock().map_err(|_| tr!("内部错误"))?;
    if let Some(cur) = b.as_ref() {
        return Err(tr!("正在{cur}，请等它完成再操作", cur));
    }
    *b = Some(what);
    trust::take_held(); // left by a job whose window didn't ask for it
    Ok(BusyGuard(state.busy.clone()))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| tr!("内部错误：{e}", e))
}

fn need_admin() -> Result<(), String> {
    if util::is_admin() {
        Ok(())
    } else {
        Err("NEED_ADMIN".into())
    }
}

// ------------------------------------------------------------------ system

/// An error in a page that nothing there handled: a line in the log, so that a PC nobody can reach
/// still tells what went wrong. Each text once, 500 characters, 20 per run.
#[tauri::command]
fn page_error(text: String) {
    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let line = text.chars().take(2000).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(500).collect::<String>();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if line.is_empty() || seen.len() >= 20 || seen.contains(&line) {
        return;
    }
    util::log(&format!("page error: {line}"));
    seen.push(line);
}

#[tauri::command]
async fn get_system_info() -> Result<system::SystemInfo, String> {
    blocking(system::system_info).await?
}

#[tauri::command]
async fn reboot_pending() -> Result<bool, String> {
    blocking(system::reboot_pending).await
}

/// 退出 in the tray menu, or the window's × when it doesn't hide to the tray. While a job runs the
/// window asks first (`quit-asked`): winget and the installers it started end with RigWise, possibly
/// halfway through replacing a program's files.
pub(crate) fn quit(app: &AppHandle) {
    if !ask_before_quit(app) {
        app.exit(0);
    }
}

/// What `quit-asked` tells the window: the job, and `defender::stage` when it is one of Defender's scans.
#[derive(Serialize, Clone)]
struct QuitAsked {
    job: String,
    scan: &'static str,
}

/// True when a job is running: the question is on its way to the window.
fn ask_before_quit(app: &AppHandle) -> bool {
    if updater::EXITING.load(std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    use tauri::Emitter;
    let Some(job) = app.state::<AppState>().in_the_way() else { return false };
    tray::show(app);
    app.emit("quit-asked", QuitAsked { job, scan: defender::stage() }).is_ok()
}

/// The answer to `quit-asked`: quit although the job isn't done. `seen`: the stage of Defender's scan that the
/// question was written for. When the scan itself has begun since, quitting means something else, so the
/// window asks again.
#[tauri::command]
fn quit_now(app: AppHandle, seen: String) {
    let stage = defender::stage();
    if !stage.is_empty() && stage != seen && ask_before_quit(&app) {
        return;
    }
    util::log("quit while a job was running, as the user chose");
    app.exit(0);
}

/// Refused while an install, a clean or a repair runs: a restart or a relaunch would cut it off.
fn idle(state: &AppState) -> Result<(), String> {
    match state.in_the_way() {
        Some(cur) => Err(tr!("正在{cur}，请等它完成再操作", cur)),
        None => Ok(()),
    }
}

/// 一起处理 says before each step that it goes on (`what`: its translated name), and None at its end.
#[tauri::command]
fn between_steps(state: State<'_, AppState>, what: Option<String>) {
    if let Ok(mut r) = state.rest.lock() {
        *r = what.map(|w| (w, std::time::Instant::now()));
    }
}

#[tauri::command]
async fn reboot_now(state: State<'_, AppState>) -> Result<(), String> {
    idle(&state)?;
    blocking(system::reboot_now).await?
}

/// What the settings have RigWise measure by itself.
fn start_measuring(app: &AppHandle) {
    let s = settings::load();
    if s.shared_memory {
        sensors::set_shared(app, true);
    }
    if s.background_monitor {
        sensors::set_background(app, true);
    }
}

fn sweep_bench_leftovers() {
    std::thread::spawn(|| bench::sweep_leftovers(&list_drives().into_iter().map(|d| d.letter).collect::<Vec<_>>()));
}

/// Why this start reads no hardware by itself (startup_guard.rs); None = a normal one.
#[tauri::command]
fn startup_held() -> Option<startup_guard::Held> {
    startup_guard::held()
}

/// 照常检查: the user wants the readings and scans after all.
#[tauri::command]
fn startup_go_on(app: AppHandle) {
    if startup_guard::holding() {
        startup_guard::go_on();
        sweep_bench_leftovers();
        start_measuring(&app);
    }
}

/// Installers running now (other programs' too), named in the restart question.
#[tauri::command]
async fn installers_running() -> Result<Vec<String>, String> {
    blocking(system::installers_running).await
}

#[tauri::command]
fn is_admin() -> bool {
    util::is_admin()
}

#[tauri::command]
fn relaunch_admin(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    idle(&state)?;
    // the elevated copy watches its own start
    startup_guard::finish();
    instance::release();
    let child = match elevation::relaunch_elevated() {
        Ok(c) => c,
        Err(e) => {
            instance::reclaim();
            return Err(e.message());
        }
    };
    if !cfg!(debug_assertions) {
        if let Some(h) = child {
            std::thread::spawn(move || elevation::wait_and_close(h));
        }
        app.exit(0);
        return Ok(());
    }
    // The development build loads its page from the dev server, which stops when this process
    // exits. So this process stays, out of sight (no window, no tray icon), until the admin
    // window closes; the release build embeds the page and simply quits.
    for w in tauri::Manager::webview_windows(&app).values() {
        let _ = w.hide();
    }
    tray::remove(&app);
    // the admin window measures for itself
    sensors::stop();
    sensors::set_background(&app, false);
    if let Some(h) = child {
        std::thread::spawn(move || {
            elevation::wait_and_close(h);
            app.exit(0);
        });
    }
    Ok(())
}

// ------------------------------------------------------------------ RigWise's own updates

#[tauri::command]
fn update_status() -> updater::Status {
    updater::status()
}

#[tauri::command]
async fn update_check(app: AppHandle) -> Result<updater::Status, String> {
    blocking(move || {
        updater::check(Some(&app), true);
        updater::status()
    })
    .await
}

#[tauri::command]
async fn update_install(app: AppHandle, state: State<'_, AppState>, unscanned_ok: Option<bool>) -> Result<Option<String>, String> {
    // held from the click to the exit: the last check with GitHub (up to 8 s), a UAC prompt and the
    // 300 ms before RigWise quits must not let a clean, an install or a repair start and be cut off
    idle(&state)?;
    let guard = begin(&state, tr!("安装机灵的更新"))?;
    let res = blocking(move || updater::install(&app, unscanned_ok.unwrap_or(false))).await?;
    if matches!(res, Ok(None)) {
        std::mem::forget(guard); // the installer runs and RigWise exits: nothing may start any more
    }
    res
}

#[tauri::command]
async fn enable_system_restore() -> Result<(), String> {
    need_admin()?;
    blocking(system::enable_system_restore).await?
}

#[tauri::command]
fn busy_state(state: State<'_, AppState>) -> Option<String> {
    state.busy.lock().ok().and_then(|b| b.clone())
}

// ------------------------------------------------------------------ settings

#[tauri::command]
fn get_settings() -> settings::Settings {
    settings::load()
}

/// The settings file was broken or couldn't be opened (settings.rs `Trouble`): the window says so until
/// the user has read it.
#[tauri::command]
fn settings_trouble() -> Option<settings::Trouble> {
    settings::trouble()
}

#[tauri::command]
fn settings_trouble_seen() {
    settings::trouble_seen()
}

#[tauri::command]
fn save_settings(app: AppHandle, settings: settings::Settings) -> Result<(), String> {
    let on = settings.ring0;
    let smu_changed = settings::load().smu_sensors != settings.smu_sensors;
    settings::save(&settings)?;
    ring0::set_enabled(on);
    if smu_changed {
        // the sampler opens (or drops) the SMU table on its next retry
        sensors::release_ring0();
    }
    i18n::apply(&settings.language);
    sensors::set_shared(&app, settings.shared_memory);
    sensors::set_background(&app, settings.background_monitor);
    Ok(())
}

/// Whether the shared memory for other programs is being written, its name and why not.
#[tauri::command]
fn shared_memory_status() -> sharedmem::Status {
    sharedmem::status()
}

#[tauri::command]
fn get_language_info() -> i18n::LangInfo {
    i18n::info()
}

#[tauri::command]
fn get_translations() -> std::collections::HashMap<String, String> {
    i18n::translations()
}

/// Save the display language ("system" or a code) and switch to it; the window reloads itself after.
#[tauri::command]
fn set_language(app: tauri::AppHandle, language: String) -> Result<(), String> {
    let mut s = settings::load();
    s.language = if language == "system" { language } else { i18n::supported(&language).ok_or("unknown language")?.to_string() };
    settings::save(&s)?;
    i18n::apply(&s.language);
    tray::refresh(&app);
    // the hover panel is made again, in the new language, on the next hover
    if let Some(w) = app.get_webview_window(tray::FLYOUT) {
        let _ = w.destroy();
    }
    util::log(&format!("language: {} -> {}", s.language, i18n::current()));
    Ok(())
}

#[tauri::command]
fn set_app_ignored(id: String, ignored: bool) -> Result<settings::Settings, String> {
    let mut s = settings::load();
    s.ignored_apps.retain(|x| !x.eq_ignore_ascii_case(&id));
    if ignored {
        s.ignored_apps.push(id);
    }
    settings::save(&s)?;
    Ok(s)
}

/// Hide a hardware tip (`key` = `Tip.id`, or `id@renew`) or show it again. Hiding replaces an
/// older entry of the same tip, so the list doesn't grow with every new event.
#[tauri::command]
fn set_tip_ignored(key: String, ignored: bool) -> Result<settings::Settings, String> {
    let mut s = settings::load();
    let id = key.split('@').next().unwrap_or_default().to_string();
    if id.is_empty() {
        return Err("empty tip id".into());
    }
    s.ignored_tips.retain(|x| x.split('@').next() != Some(id.as_str()));
    if ignored {
        s.ignored_tips.push(key);
    }
    settings::save(&s)?;
    Ok(s)
}

#[tauri::command]
fn ignore_registry(ids: Vec<String>) -> Result<(), String> {
    let mut s = settings::load();
    for id in ids {
        if !s.ignored_registry.contains(&id) {
            s.ignored_registry.push(id);
        }
    }
    settings::save(&s)
}

// ------------------------------------------------------------------ software

#[tauri::command]
async fn scan_apps(state: State<'_, AppState>) -> Result<apps::AppScan, String> {
    let cache = state.apps.clone();
    blocking(move || {
        let r = apps::scan(&settings::load());
        if let Ok(mut c) = cache.lock() {
            *c = r.clone();
        }
        r
    })
    .await
}

/// The user's decision on an update that was held back (trust.rs): "signer" approves one installer
/// by SHA-256 although its publisher changed, "wait" installs a version before the waiting time is over,
/// "unscanned" approves one installer no antivirus could look at, "unsigned" a program whose installers
/// carry no signature.
#[tauri::command]
fn approve_install(kind: String, id: String, value: String) -> Result<(), String> {
    trust::approve(&kind, &id, &value)?;
    util::log(&match kind.as_str() {
        "signer" => tr!("用户确认：{id} 的签名者变了也安装这个安装包（SHA-256 {value}）", id, value),
        "unscanned" => tr!("用户确认：{id} 没查过病毒也安装这个安装包（SHA-256 {value}）", id, value),
        "unsigned" => tr!("用户确认：{id} 的安装包没有签名也信任它", id),
        _ => tr!("用户确认：{id} {value} 不等了，现在就装", id, value),
    });
    Ok(())
}

/// What the command that just failed is waiting for, if it stopped to ask (trust.rs `Held`).
#[tauri::command]
fn held_install() -> Option<trust::Held> {
    trust::take_held()
}

/// What `close_blockers` did. `result`: the update is finished with it, because the new version was
/// on the PC already (apps::switch_package); without it the window runs the update again.
#[derive(Serialize)]
struct CloseOutcome {
    #[serde(flatten)]
    report: blockers::CloseReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<apps::ItemResult>,
    /// the user pressed 停止 while the programs were being closed: no retry
    stopped: bool,
}

/// The user's click on 关闭这些程序并重试: close the old version's programs that kept an update out
/// (blockers.rs). Stopping a service needs admin rights.
#[tauri::command]
async fn close_blockers(app: AppHandle, state: State<'_, AppState>, id: String, blockers: Vec<blockers::Blocker>) -> Result<CloseOutcome, String> {
    if blockers.iter().any(|b| !b.service.is_empty()) && !util::is_admin() {
        return Err("NEED_ADMIN".into());
    }
    // nothing is closed for an update that can't run again
    if !apps::waits_for_close(&id) && !state.apps.lock().map_err(|_| tr!("内部错误"))?.updates.iter().any(|u| u.id == id) {
        return Err(tr!("找不到这个软件的更新，请重新扫描"));
    }
    // a job of its own: nothing else starts while programs are being closed
    let guard = begin(&state, tr!("关闭占用的程序"))?;
    let apps = blockers.iter().map(|b| b.label.as_str()).collect::<Vec<_>>().join(", ");
    util::log(&tr!("用户确认：关闭 {id} 旧版本还在运行的程序（{apps}），然后重新安装", id, apps));
    blocking(move || {
        let _g = guard;
        apps::clear_stops(std::slice::from_ref(&id));
        blockers::mark_closed_for_retry(&id);
        let report = blockers::close(&id, &blockers);
        let stopped = !apps::begin_install(&id);
        let result = if stopped { None } else { apps::switch_package(&id, &Reporter::new(&app, "apps")) };
        if stopped {
            blockers::restart_services(&id);
        }
        if stopped || result.is_some() {
            blockers::take_closed_for_retry(&id);
        }
        apps::clear_stops(std::slice::from_ref(&id));
        CloseOutcome { report, result, stopped }
    })
    .await
}

/// The user's click on 关闭它: close the programs an app's installer opened by itself
/// (blockers::opened_since).
#[tauri::command]
async fn close_opened(state: State<'_, AppState>, id: String, programs: Vec<blockers::Blocker>) -> Result<blockers::CloseReport, String> {
    let guard = begin(&state, tr!("关闭软件"))?;
    let apps = programs.iter().map(|b| b.label.as_str()).collect::<Vec<_>>().join(", ");
    util::log(&tr!("用户确认：关闭 {id} 更新后自己打开的程序（{apps}）", id, apps));
    blocking(move || {
        let _g = guard;
        blockers::close(&id, &programs)
    })
    .await
}

/// Start the services `close_blockers` stopped, when the retry they were stopped for can't run.
#[tauri::command]
async fn restart_blocked_services(id: String) -> Result<Vec<String>, String> {
    blocking(move || blockers::restart_services(&id)).await
}

#[tauri::command]
/// `close`: (id, exe names) of the running programs the user agreed to close (关闭并更新); they are
/// closed right before that app's installer starts (apps::install).
/// `pin`: (id, version) to install instead of winget's newest, only a version a result offered
/// (apps::pinned_version: Audacity 3.7.9 when 4.0.2 changed installer kind).
async fn update_apps(app: AppHandle, state: State<'_, AppState>, ids: Vec<String>, close: Option<Vec<(String, Vec<String>)>>, pin: Option<Vec<(String, String)>>) -> Result<Vec<apps::ItemResult>, String> {
    let close = close.unwrap_or_default();
    let pin: Vec<(String, String)> = pin.unwrap_or_default().into_iter().filter(|(id, v)| apps::pinned_version(id, v)).collect();
    let guard = begin(&state, tr!("更新软件"))?;
    let scan = state.apps.lock().map_err(|_| tr!("内部错误"))?.clone();
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let s = settings::load();
        let rep = Reporter::new(&app, "apps");
        util::log(&tr!("开始更新 {n} 个软件", n = ids.len()));
        apps::clear_stops(&ids);
        let items: Vec<(apps::AppUpdate, Option<apps::InstalledApp>)> = ids
            .iter()
            .filter_map(|id| {
                let mut u = scan.updates.iter().find(|u| &u.id == id)?.clone();
                if let Some((_, v)) = pin.iter().find(|(i, _)| i == id) {
                    u.available = v.clone();
                }
                let arp = scan.installed.iter().find(|a| a.update_id.as_deref() == Some(id.as_str())).cloned();
                Some((u, arp))
            })
            .collect();
        // Downloads and checks run ahead on their own thread while one app installs: the channel
        // holds one finished download and the thread works on the next, so at most two wait.
        // Installs stay one at a time, in the order picked.
        let abort = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::sync_channel::<apps::Prepared>(1);
        let ahead = {
            let (items, s, rep, abort) = (items.clone(), s.clone(), rep.clone(), abort.clone());
            std::thread::spawn(move || {
                for (u, arp) in &items {
                    if abort.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let p = apps::prepare(u, arp.as_ref(), &s, &rep, &|| abort.load(std::sync::atomic::Ordering::Relaxed));
                    if let Err(e) = tx.send(p) {
                        e.0.discard();
                        break;
                    }
                }
            })
        };
        let mut out = Vec::new();
        // After a timeout the old installer may still be running: don't start the next one.
        let mut stopped = false;
        for (u, arp) in &items {
            if stopped {
                out.push(apps::skipped_after_timeout(u, &rep));
                continue;
            }
            let Ok(p) = rx.recv() else {
                out.push(apps::skipped_after_timeout(u, &rep));
                continue;
            };
            let named = close.iter().find(|(id, _)| id == &u.id).map(|(_, exes)| exes.as_slice()).unwrap_or_default();
            let (r, stop) = apps::install(u, arp.as_ref(), &s, &rep, p, named);
            out.push(r);
            stopped = stop;
            if stop {
                abort.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        // what was downloaded for the apps that were skipped
        for p in rx.iter() {
            p.discard();
        }
        let _ = ahead.join();
        apps::clear_stops(&ids);
        out
    })
    .await
}

/// 卸载旧版并装上新版 on an update result (apps::replace).
#[tauri::command]
async fn replace_app(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<apps::ItemResult, String> {
    if !util::is_admin() {
        return Err("NEED_ADMIN".into());
    }
    let guard = begin(&state, tr!("卸载旧版并装上新版"))?;
    let scan = state.apps.lock().map_err(|_| tr!("内部错误"))?.clone();
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let u = scan.updates.iter().find(|u| u.id == id).cloned().ok_or_else(|| tr!("找不到这个软件的更新，请重新扫描"))?;
        let arp = scan.installed.iter().find(|a| a.update_id.as_deref() == Some(id.as_str())).cloned().ok_or_else(|| tr!("没能对应到已安装的记录，请重新扫描"))?;
        let r = apps::replace(&u, &arp, &settings::load(), &Reporter::new(&app, "apps"));
        if r.message == "NEED_ADMIN" {
            return Err(r.message);
        }
        Ok(r)
    })
    .await?
}

/// 停止 for one app of the running batch: true when it will not be installed, false when its
/// installer has already started (that one runs to the end).
#[tauri::command]
fn stop_app_update(id: String) -> bool {
    let ok = apps::request_stop(&id);
    util::log(&if ok { tr!("用户停止了 {id} 的更新", id) } else { tr!("{id} 已经开始安装，没法停止", id) });
    ok
}

/// 跳过 for the driver that is downloading: false when its download is over.
#[tauri::command]
fn skip_driver_download(id: String) -> bool {
    let ok = drivers::skip_download(&id);
    util::log(&format!("the user skipped the download of {id}: {}", if ok { "stopping" } else { "it isn't downloading any more" }));
    ok
}

/// The installed versions' running programs, which the installers would close, per app.
#[derive(Serialize)]
struct InUse {
    id: String,
    /// as the dialog names them: a window's title, a service's name or the exe
    programs: Vec<String>,
    /// their exe names, sent back when the user agreed to close them
    exes: Vec<String>,
}

/// Which of the listed updates are still in their waiting time (trust.rs `waiting`).
#[tauri::command]
async fn apps_waiting(state: State<'_, AppState>) -> Result<Vec<trust::Waiting>, String> {
    let updates = state.apps.lock().map_err(|_| tr!("内部错误"))?.updates.clone();
    blocking(move || trust::waiting(&updates, settings::load().release_wait_days())).await
}

#[tauri::command]
async fn apps_in_use(state: State<'_, AppState>, ids: Vec<String>) -> Result<Vec<InUse>, String> {
    let scan = state.apps.lock().map_err(|_| tr!("内部错误"))?.clone();
    blocking(move || {
        ids.iter()
            .filter_map(|id| {
                let u = scan.updates.iter().find(|u| &u.id == id)?;
                let arp = scan.installed.iter().find(|a| a.update_id.as_deref() == Some(id.as_str()));
                let (mut programs, mut exes): (Vec<String>, Vec<String>) = (vec![], vec![]);
                for b in apps::running_programs(u, arp) {
                    let name = blockers::shown(&b);
                    if !programs.contains(&name) {
                        programs.push(name);
                    }
                    if !exes.contains(&b.exe) {
                        exes.push(b.exe);
                    }
                }
                (!programs.is_empty()).then(|| InUse { id: id.clone(), programs, exes })
            })
            .collect()
    })
    .await
}

// ------------------------------------------------------------------ drivers

#[derive(Serialize)]
struct InstallOutcome {
    /// Set when the restore point could not be made; nothing was installed and the
    /// window should ask the user whether to continue without one.
    confirm: Option<String>,
    restore_point: String,
    results: Vec<apps::ItemResult>,
}

/// `repeat`: the window scans again by itself after the connection lost a part (`DriverScan.again`).
#[tauri::command]
async fn scan_drivers(state: State<'_, AppState>, repeat: Option<bool>) -> Result<drivers::DriverScan, String> {
    let cache = state.drivers.clone();
    blocking(move || {
        startup_guard::step("drivers");
        let mut r = drivers::scan(&settings::load());
        // the BIOS lookup may have learnt the running BIOS's AGESA from its maker's notes: an earlier
        // hardware read judged AMD's fixes without it
        if let Ok(mut g) = HW.lock() {
            if let Some(h) = g.as_mut() {
                if bios::refresh_noted(&h.cpu, &h.board, &mut h.bios) {
                    r.firmware = Some(h.bios.clone());
                }
            }
        }
        if let Ok(mut c) = cache.lock() {
            if repeat.unwrap_or(false) {
                drivers::keep_found(&mut r, &c);
            }
            *c = r.clone();
        }
        r
    })
    .await
}

/// Look this PC's devices up in the Microsoft Update Catalog (after `scan_drivers`, whose
/// Windows Update offers are not listed twice).
#[tauri::command]
async fn scan_catalog_drivers(app: AppHandle, state: State<'_, AppState>) -> Result<catdrv::CatalogScan, String> {
    let wu: Vec<catdrv::WuOffer> = state
        .drivers
        .lock()
        .map_err(|_| tr!("内部错误"))?
        .wu_drivers
        .iter()
        .map(|d| catdrv::WuOffer { id: d.id.clone(), title: d.title.clone(), hwid: d.hwid.to_lowercase(), older: d.older, class: d.class.clone() })
        .collect();
    let cache = state.catalog.clone();
    let drivers = state.drivers.clone();
    blocking(move || {
        let mut r = catdrv::scan(&wu, &Reporter::new(&app, "catdrv"));
        if let Ok(d) = drivers.lock() {
            drivers::mark_catalog(&mut r, &d.maker_new, &d.gpus);
        }
        // kept for installing only when it was made against the Windows Update offers of the
        // newest driver scan: a rescan that finished meanwhile may offer what this one listed
        // (0.8.18 review; the window drops such a result too and asks again)
        let same = drivers.lock().is_ok_and(|d| d.wu_drivers.iter().map(|x| &x.id).eq(wu.iter().map(|x| &x.id)));
        if same {
            if let Ok(mut c) = cache.lock() {
                *c = r.clone();
            }
        }
        r
    })
    .await
}

#[tauri::command]
async fn install_drivers(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    nvidia: bool,
    catalog: Option<Vec<String>>,
    intel: Option<Vec<String>>,
    amd: Option<Vec<String>>,
    skip_restore_point: bool,
) -> Result<InstallOutcome, String> {
    need_admin()?;
    let guard = begin(&state, tr!("安装驱动"))?;
    let scan = state.drivers.lock().map_err(|_| tr!("内部错误"))?.clone();
    let catalog = catalog.unwrap_or_default();
    // only packages the last catalog scan found, never what the window sends
    let cat: Vec<catdrv::CatalogDriver> = {
        let c = state.catalog.lock().map_err(|_| tr!("内部错误"))?;
        catalog.iter().filter_map(|g| c.drivers.iter().find(|d| &d.guid == g).cloned()).collect()
    };
    let cat_cache = state.catalog.clone();
    // Intel packages from the last scan's offers, by device; one entry per package
    let intel = intel.unwrap_or_default();
    let mut intel_groups: Vec<Vec<intelcat::Offer>> = Vec::new();
    for o in scan.intel_offers.iter().filter(|o| o.can_install && intel.contains(&o.instance)) {
        match intel_groups.iter_mut().find(|g| g[0].package_id == o.package_id) {
            Some(g) => g.push(o.clone()),
            None => intel_groups.push(vec![o.clone()]),
        }
    }
    let amd = amd.unwrap_or_default();
    let amd_offers: Vec<amddrv::Offer> = scan.amd_offers.iter().filter(|o| o.can_install && amd.contains(&o.id)).cloned().collect();
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let s = settings::load();
        let rep = Reporter::new(&app, "drivers");
        let mut results = Vec::new();
        let mut todo = Vec::new();
        drivers::take_skipped();
        for d in cat {
            match catdrv::already_installed(&d) {
                Some(r) => results.push(r),
                None => todo.push(d),
            }
        }
        let mut intel_todo = Vec::new();
        for g in intel_groups {
            match intelcat::already_installed(&g) {
                Some(r) => results.push(r),
                None => intel_todo.push(g),
            }
        }
        let mut amd_todo = Vec::new();
        for o in amd_offers {
            match amddrv::already_installed(&o) {
                Some(r) => results.push(r),
                None => amd_todo.push(o),
            }
        }
        let mut rp_msg = String::new();
        if s.restore_point && !skip_restore_point && (nvidia || !ids.is_empty() || !todo.is_empty() || !intel_todo.is_empty() || !amd_todo.is_empty()) {
            rep.send("restore", "restore", &tr!("正在创建系统还原点（万一新驱动有问题可以退回）…"));
            let rp = system::create_restore_point(&tr!("RigWise 安装驱动之前"), &rep);
            if !rp.ok {
                return InstallOutcome { confirm: Some(rp.message), restore_point: String::new(), results: vec![] };
            }
            rp_msg = rp.message;
            // that can take minutes when Windows itself was installing: what it put on meanwhile needn't go in again
            todo.retain(|d| catdrv::already_installed(d).map(|r| results.push(r)).is_none());
            intel_todo.retain(|g| intelcat::already_installed(g).map(|r| results.push(r)).is_none());
            amd_todo.retain(|o| amddrv::already_installed(o).map(|r| results.push(r)).is_none());
        }
        // Everything is downloaded and checked before the first install: a network adapter's new
        // driver drops the connection for a few seconds, and the next driver's download then failed
        // (MediaTek Wi-Fi and Bluetooth, COLORFUL X870E, 2026-12-25). A failed download ends only its
        // own item.
        // skipped by the user while it came in: the others go on
        let skipped = |r: apps::ItemResult| if drivers::take_skipped() { apps::stopped_result(r, &rep) } else { r };
        let got_nvidia = scan.gpus.iter().find(|g| nvidia && g.vendor == "nvidia" && g.update_available).map(|g| drivers::get_nvidia(g, &s, &rep).map_err(skipped));
        let got_wu = (!ids.is_empty()).then(|| wu::get_ready(&ids, "Driver", &rep));
        let mut got_cat = Vec::new();
        for d in &todo {
            if d.kind == "store" {
                util::log(&tr!("换用这台电脑上已有的驱动 {model} {version}（{inf}）", model = d.model, version = d.version, inf = d.guid.trim_start_matches("store:")));
            } else {
                util::log(&tr!("从微软驱动目录安装 {model} {version}（{guid}）", model = d.model, version = d.version, guid = d.guid));
            }
            got_cat.push(catdrv::get_ready(d, &s, &rep).map_err(skipped));
        }
        let mut got_intel = Vec::new();
        for g in &intel_todo {
            util::log(&tr!("从 Intel 官网安装 {package} {version}", package = g[0].package, version = g[0].version));
            got_intel.push(intelcat::get_ready(g, &s, &rep).map_err(skipped));
        }
        let mut got_amd = Vec::new();
        for o in &amd_todo {
            util::log(&tr!("从 AMD 官网安装 {package}", package = amddrv::package_name(o)));
            got_amd.push(amddrv::get_ready(o, &s, &rep).map_err(skipped));
        }

        // the installs; each waits for the connection to come back, for the makers' installers that go
        // online themselves and for the rescan after the last one
        let mut net = drivers::Connection::now();
        // Windows Update's drivers that NVIDIA's own install left older than what runs now
        let mut overtaken: Vec<String> = Vec::new();
        if let Some(got) = got_nvidia {
            let r = got.map_or_else(|failed| failed, |x| drivers::install_nvidia(x, &s, &rep));
            let installed = r.ok;
            results.push(r);
            // Windows Update's older driver for the same card must not go over it now
            for (id, title, now) in if installed { drivers::overtaken(&scan.wu_drivers, &ids) } else { vec![] } {
                let message = tr!("没有装：设备现在用的是 {now}，比 Windows 更新的这一版新", now);
                util::log(&format!("{title}: {message}"));
                rep.send(&id, "done", &message);
                overtaken.push(id.clone());
                results.push(apps::ItemResult { id, name: title, ok: true, verified: true, message, ..Default::default() });
            }
            net.wait(&rep);
        }
        if let Some(got) = got_wu {
            // a graphics driver from Windows Update replaces the driver under NVIDIA's libraries too
            let display: Vec<&String> =
                scan.wu_drivers.iter().filter(|d| ids.contains(&d.id) && !overtaken.contains(&d.id) && catdrv::is_display(&d.class)).map(|d| &d.id).collect();
            let swap = (!display.is_empty()).then(nvml::close_for_driver_swap);
            let arc = (!display.is_empty()).then(igcl::close_for_driver_swap);
            let mut done = got.install(&overtaken, &rep);
            if let Some(note) = swap.as_ref().and_then(|s| s.reopen_note()) {
                for r in done.iter_mut().filter(|r| r.ok && display.contains(&&r.id)) {
                    r.checks.push(note.clone());
                }
            }
            results.extend(done);
            drop((swap, arc));
            net.wait(&rep);
        }
        for got in got_cat {
            results.push(got.map_or_else(|failed| failed, |x| catdrv::install(x, &s, &rep)));
            net.wait(&rep);
        }
        for got in got_intel {
            results.push(got.map_or_else(|failed| failed, |x| intelcat::install(x, &s, &rep)));
            net.wait(&rep);
        }
        for got in got_amd {
            results.push(got.map_or_else(|failed| failed, |x| amddrv::install(x, &s, &rep)));
            net.wait(&rep);
        }
        // installed: no longer on offer, even before the next scan
        if let Ok(mut c) = cat_cache.lock() {
            c.drivers.retain(|d| !results.iter().any(|r| r.ok && r.id == d.guid));
        }
        InstallOutcome { confirm: None, restore_point: rp_msg, results }
    })
    .await
}

// ------------------------------------------------------------------ Windows Update

/// Make a restore point first (if the setting is on). Err(message) = could not, ask the user.
/// `what` (translated) goes into the restore point's name: "RigWise {what}之前".
fn restore_point_first(s: &settings::Settings, skip: bool, rep: &Reporter, what: &str) -> Result<String, String> {
    if !s.restore_point || skip {
        return Ok(String::new());
    }
    rep.send("restore", "restore", &tr!("正在创建系统还原点（万一有问题可以退回）…"));
    let rp = system::create_restore_point(&tr!("RigWise {what}之前", what), rep);
    if rp.ok { Ok(rp.message) } else { Err(rp.message) }
}

#[tauri::command]
async fn install_windows_updates(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    skip_restore_point: bool,
) -> Result<InstallOutcome, String> {
    need_admin()?;
    let guard = begin(&state, tr!("安装 Windows 更新"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let s = settings::load();
        let rep = Reporter::new(&app, "winupdate");
        let rp = match restore_point_first(&s, skip_restore_point, &rep, &tr!("安装 Windows 更新")) {
            Ok(m) => m,
            Err(m) => return InstallOutcome { confirm: Some(m), restore_point: String::new(), results: vec![] },
        };
        let results = wu::install(&ids, "Software", &rep);
        InstallOutcome { confirm: None, restore_point: rp, results }
    })
    .await
}

#[tauri::command]
async fn wu_history() -> Result<wufix::WuHistory, String> {
    let h = blocking(wufix::page_history).await?;
    if !h.error.is_empty() {
        util::log(&format!("Windows Update history: {}", h.error));
    }
    Ok(h)
}

#[tauri::command]
async fn wu_health() -> Result<Vec<wufix::Check>, String> {
    blocking(wufix::health).await
}

#[tauri::command]
fn explain_error(code: String) -> Option<wuerr::ErrInfo> {
    parse_code(&code).map(wuerr::explain)
}

/// "0x800f081f", "800F081F" or the decimal form Windows sometimes shows ("-2146498529").
fn parse_code(code: &str) -> Option<u32> {
    let c = code.trim();
    if let Some(h) = c.strip_prefix("0x").or_else(|| c.strip_prefix("0X")) {
        return u32::from_str_radix(h, 16).ok();
    }
    if c.starts_with('-') {
        return c.parse::<i64>().ok().filter(|v| *v >= i32::MIN as i64).map(|v| v as i32 as u32);
    }
    if c.len() != 8 && !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit()) {
        return c.parse::<u64>().ok().filter(|v| *v <= u32::MAX as u64).map(|v| v as u32);
    }
    u32::from_str_radix(c, 16).ok()
}

/// One repair action: reset / services / time / proxy / policy.
#[tauri::command]
async fn wu_action(app: AppHandle, state: State<'_, AppState>, action: String) -> Result<Vec<String>, String> {
    need_admin()?;
    let guard = begin(&state, tr!("修复 Windows 更新"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let rep = Reporter::new(&app, "wufix");
        let mut checks = Vec::new();
        // These change system settings (update policy keys, service start types, the WinHTTP
        // proxy): make a restore point first, like every other command that touches the registry.
        // This command cannot ask "continue without one?", so nothing is changed if it fails.
        if matches!(action.as_str(), "policy" | "services" | "proxy") {
            let s = settings::load();
            match restore_point_first(&s, false, &rep, &tr!("修复 Windows 更新")) {
                Ok(m) if !m.is_empty() => checks.push(format!("✔ {m}")),
                Ok(_) => {}
                Err(m) => {
                    return Err(tr!("{m}。为了安全，这次什么都没有改。可以先开启 Windows 的“系统还原”再试，或在“设置”里关掉“安装驱动、系统更新或修复注册表之前创建系统还原点”后再试", m));
                }
            }
        }
        let done = match action.as_str() {
            "reset" => wufix::reset_components(&rep),
            "services" => wufix::fix_services(&rep),
            "time" => wufix::fix_time(&rep),
            "proxy" => wufix::fix_proxy(&rep),
            "policy" => wufix::clear_policy(&rep),
            _ => Err(tr!("未知的操作")),
        }?;
        checks.extend(done);
        Ok(checks)
    })
    .await?
}

/// The full repair ladder for one failing update.
#[tauri::command]
async fn wu_fix(
    app: AppHandle,
    state: State<'_, AppState>,
    kb: String,
    title: String,
    code: String,
    skip_restore_point: bool,
) -> Result<InstallOutcome, String> {
    need_admin()?;
    let guard = begin(&state, tr!("强力修复 Windows 更新"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let s = settings::load();
        let rep = Reporter::new(&app, "wufix");
        let rp = match restore_point_first(&s, skip_restore_point, &rep, &tr!("修复 Windows 更新")) {
            Ok(m) => m,
            Err(m) => return InstallOutcome { confirm: Some(m), restore_point: String::new(), results: vec![] },
        };
        let c = u32::from_str_radix(code.trim().trim_start_matches("0x").trim_start_matches("0X"), 16).unwrap_or(0x80240FFF);
        let r = wufix::fix_update(&kb, &title, c, &s, &rep);
        InstallOutcome { confirm: None, restore_point: rp, results: vec![r] }
    })
    .await
}

#[tauri::command]
async fn catalog_install(
    app: AppHandle,
    state: State<'_, AppState>,
    kb: String,
    title: String,
    skip_restore_point: bool,
) -> Result<InstallOutcome, String> {
    need_admin()?;
    let guard = begin(&state, tr!("从微软目录安装更新"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let s = settings::load();
        let rep = Reporter::new(&app, "wufix");
        let rp = match restore_point_first(&s, skip_restore_point, &rep, &tr!("安装更新")) {
            Ok(m) => m,
            Err(m) => return InstallOutcome { confirm: Some(m), restore_point: String::new(), results: vec![] },
        };
        let r = wufix::catalog_install(&kb, &title, &s, &rep);
        InstallOutcome { confirm: None, restore_point: rp, results: vec![r] }
    })
    .await
}

// ------------------------------------------------------------------ system repair

/// tool: dism_check / dism_scan / dism_restore / dism_cleanup / sfc / full (DISM restore, then SFC)
#[tauri::command]
async fn run_repair(app: AppHandle, state: State<'_, AppState>, tool: String) -> Result<Vec<repair::RepairResult>, String> {
    need_admin()?;
    let guard = begin(&state, tr!("修复系统"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let rep = Reporter::new(&app, "repair");
        match tool.as_str() {
            "dism_check" => vec![repair::dism("check", &rep)],
            "dism_scan" => vec![repair::dism("scan", &rep)],
            "dism_restore" => vec![repair::dism("restore", &rep)],
            "dism_cleanup" => vec![repair::dism("cleanup", &rep)],
            "sfc" => vec![repair::sfc(&rep)],
            _ => {
                let d = repair::dism("restore", &rep);
                let s = repair::sfc(&rep);
                vec![d, s]
            }
        }
    })
    .await
}

// ------------------------------------------------------------------ safety check (defender.rs)

/// Which antivirus protects this PC, and the last scan. Read-only, no administrator rights needed.
#[tauri::command]
async fn safety_status() -> Result<defender::Status, String> {
    blocking(defender::status).await
}

/// kind: quick / full. The first scan ever needs `confirmed`: the user has read that Defender deals
/// with what it finds by itself.
#[tauri::command]
async fn safety_scan(app: AppHandle, state: State<'_, AppState>, kind: String, confirmed: bool) -> Result<defender::ScanResult, String> {
    need_admin()?;
    if !matches!(kind.as_str(), "quick" | "full") {
        return Err(tr!("内部错误"));
    }
    let mut s = settings::load();
    if !s.defender_confirmed {
        if !confirmed {
            return Err("CONFIRM_FIRST".into());
        }
        s.defender_confirmed = true;
        settings::save(&s)?;
    }
    let guard = begin(&state, tr!("用 Microsoft Defender 扫描"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        defender::scan(&kind, &Reporter::new(&app, "safety"))
    })
    .await?
}

/// False when no scan of ours runs.
#[tauri::command]
fn safety_stop() -> bool {
    defender::stop()
}

/// What stands in the way of Defender's offline scan. Read-only.
#[tauri::command]
async fn offline_scan_check() -> Result<defender::OfflineCheck, String> {
    need_admin()?;
    blocking(defender::offline_check).await
}

/// Restarts the PC into Defender's offline scan; comes back only when Windows didn't restart.
/// `confirmed`: the user was told that the PC restarts at once, and clicked 重启并扫描.
#[tauri::command]
async fn offline_scan_start(app: AppHandle, state: State<'_, AppState>, confirmed: bool) -> Result<(), String> {
    need_admin()?;
    if !confirmed {
        return Err("CONFIRM_FIRST".into());
    }
    let guard = begin(&state, tr!("安排离线扫描"))?;
    blocking(move || {
        let _g = guard;
        defender::offline_start(&Reporter::new(&app, "safety"))
    })
    .await?
}

/// A page of Windows Security: threat / settings / history / providers, or its start page.
#[tauri::command]
fn open_windows_security(page: String) {
    let _ = std::process::Command::new("explorer.exe").env_remove("WEBVIEW2_USER_DATA_FOLDER").arg(defender::security_page(&page)).spawn();
}

// ------------------------------------------------------------------ disks

#[tauri::command]
async fn scan_disks(app: AppHandle) -> Result<disk::DiskScan, String> {
    blocking(move || {
        startup_guard::step("disk_health");
        disk::scan(&Reporter::new(&app, "disks"))
    })
    .await
}

/// 清空整块硬盘 (wipe.rs): every disk with what is on it, and why some can't be wiped. Changes nothing.
#[tauri::command]
async fn scan_wipe() -> Result<Vec<wipe::WipeDisk>, String> {
    blocking(wipe::list).await?
}

/// Takes everything off one disk. `confirmed`: the user has read what is on it, ticked that all of it may
/// go, and clicked 清空.
#[tauri::command]
async fn wipe_disk(app: AppHandle, state: State<'_, AppState>, key: String, confirmed: bool, destroy: bool, volume: bool) -> Result<wipe::Wiped, String> {
    need_admin()?;
    let guard = begin(&state, tr!("清空硬盘"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        wipe::wipe(&key, confirmed, destroy, volume, &Reporter::new(&app, "wipe"))
    })
    .await?
}

/// 搬到新硬盘 (moving.rs): the disks Windows would fit on, and their makers' own tools for it.
#[tauri::command]
async fn scan_moving() -> Result<moving::Moving, String> {
    blocking(moving::scan).await?
}

/// 找回误删的文件 (undelete.rs): the volumes that can be searched, and those the files can go to.
#[tauri::command]
async fn undelete_drives() -> Result<Vec<undelete::Drive>, String> {
    blocking(undelete::drives).await
}

/// Looks for deleted files on one volume; reads only. `deep`: by their content too, which takes long.
#[tauri::command]
async fn undelete_scan(app: AppHandle, state: State<'_, AppState>, id: String, deep: bool) -> Result<undelete::Summary, String> {
    need_admin()?;
    let guard = begin(&state, tr!("查找误删的文件"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        undelete::scan(&id, deep, &Reporter::new(&app, "undelete"))
    })
    .await?
}

#[tauri::command]
async fn undelete_list(filter: undelete::Filter) -> Result<undelete::Listed, String> {
    blocking(move || undelete::list(&filter)).await
}

/// The partitions of a disk or an image; `all`: also those no partition table names. Reads only.
#[tauri::command]
async fn undelete_partitions(app: AppHandle, state: State<'_, AppState>, what: String, all: bool) -> Result<undelete::Partitions, String> {
    need_admin()?;
    let guard = begin(&state, tr!("查找丢失的分区"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        undelete::partitions(&what, all, &Reporter::new(&app, "undelete"))
    })
    .await?
}

/// 做镜像 (imaging.rs): the disks, and the images that are there already.
#[tauri::command]
async fn imaging_disks() -> Result<(Vec<imaging::Disk>, Vec<imaging::Image>), String> {
    blocking(|| (imaging::disks(), imaging::images())).await
}

#[tauri::command]
async fn imaging_targets(number: u32) -> Result<Vec<imaging::Target>, String> {
    blocking(move || imaging::targets(number)).await?
}

/// Reads a disk out into a file on another drive.
#[tauri::command]
async fn imaging_make(app: AppHandle, state: State<'_, AppState>, number: u32, letter: String) -> Result<imaging::Made, String> {
    need_admin()?;
    let guard = begin(&state, tr!("给硬盘做镜像"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        imaging::make(number, &letter, &Reporter::new(&app, "imaging"))
    })
    .await?
}

/// Goes on with an image that isn't finished.
#[tauri::command]
async fn imaging_resume(app: AppHandle, state: State<'_, AppState>, path: String) -> Result<imaging::Made, String> {
    need_admin()?;
    let guard = begin(&state, tr!("给硬盘做镜像"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        imaging::resume(&path, &Reporter::new(&app, "imaging"))
    })
    .await?
}

/// Opens the folder of the image that was made last.
#[tauri::command]
fn imaging_show() -> Result<String, String> {
    imaging::show()
}

/// Copies the chosen files into a new folder on another drive.
#[tauri::command]
async fn undelete_save(app: AppHandle, state: State<'_, AppState>, ids: Vec<usize>, letter: String) -> Result<undelete::Saved, String> {
    need_admin()?;
    let guard = begin(&state, tr!("保存找回的文件"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        undelete::save(&ids, &letter, &Reporter::new(&app, "undelete"))
    })
    .await?
}

// ------------------------------------------------------------------ on a USB stick (portable.rs)

#[tauri::command]
async fn portable_info() -> Result<portable::Info, String> {
    blocking(portable::info).await
}

/// The sticks RigWise could go onto, and what is on them now. Reads only.
#[tauri::command]
async fn portable_sticks() -> Result<Vec<portable::Stick>, String> {
    blocking(portable::sticks).await
}

#[tauri::command]
async fn portable_make(state: State<'_, AppState>, letter: String, clean: bool) -> Result<portable::Stick, String> {
    let guard = begin(&state, tr!("制作 U 盘版"))?;
    blocking(move || {
        let _g = guard;
        portable::make(&letter, clean)
    })
    .await?
}

#[tauri::command]
async fn portable_show(letter: String) -> Result<String, String> {
    blocking(move || portable::show(&letter)).await?
}

/// How the window looks (theme, zoom …): `new` keeps it on the stick, without it what is there is read.
#[tauri::command]
async fn portable_looks(new: Option<serde_json::Map<String, serde_json::Value>>) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    blocking(move || portable::looks(new)).await
}

/// Opens the folder the found files were saved into.
#[tauri::command]
fn undelete_show() -> Result<String, String> {
    undelete::show()
}

#[tauri::command]
fn undelete_cancel() {
    undelete::cancel();
}

#[tauri::command]
async fn install_smartctl(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let guard = begin(&state, tr!("安装 smartmontools"))?;
    blocking(move || {
        let _g = guard;
        disk::install_smartctl(&Reporter::new(&app, "disks"))
    })
    .await?
}

#[tauri::command]
async fn rescan_devices() -> Result<String, String> {
    need_admin()?;
    blocking(|| {
        let o = util::run("pnputil.exe", &["/scan-devices"], std::time::Duration::from_secs(120))?;
        if o.ok() { Ok(tr!("已重新检测硬件")) } else { Err(o.stdout.trim().to_string()) }
    })
    .await?
}

/// Stop a device that Windows shows with a fault and start it again (devrestart.rs).
#[tauri::command]
async fn restart_device(state: State<'_, AppState>, instance: String) -> Result<devrestart::Outcome, String> {
    need_admin()?;
    let guard = begin(&state, tr!("重启设备"))?;
    blocking(move || {
        let _g = guard;
        devrestart::restart(&instance)
    })
    .await?
}

/// Open Intel's or AMD's own driver tool (vendortools.rs).
#[tauri::command]
fn open_vendor_tool(tool: String) -> Result<(), String> {
    vendortools::open(&tool)
}

#[tauri::command]
async fn install_vendor_tool(app: AppHandle, state: State<'_, AppState>, tool: String) -> Result<String, String> {
    let guard = begin(&state, tr!("安装 Intel 驱动与支持助理"))?;
    blocking(move || {
        let _g = guard;
        vendortools::install(&tool, &settings::load(), &Reporter::new(&app, "drivers"))
    })
    .await?
}

/// ASUS Armoury Crate's state on this PC (armoury.rs); null where it has no business.
#[tauri::command]
async fn armoury_status() -> Result<Option<armoury::Status>, String> {
    blocking(armoury::status).await
}

#[tauri::command]
fn armoury_open() -> Result<(), String> {
    armoury::open()
}

#[derive(Serialize)]
struct ArmouryOutcome {
    confirm: Option<String>,
    restore_point: String,
    results: Vec<armoury::Repaired>,
}

/// Write the lost version keys of lighting parts again with the parts' own cached setups, or bring the
/// main service up to date with the setup in Armoury Crate's own package.
#[tauri::command]
async fn armoury_repair(app: AppHandle, state: State<'_, AppState>, ids: Vec<String>, skip_restore_point: bool) -> Result<ArmouryOutcome, String> {
    need_admin()?;
    let guard = begin(&state, tr!("修复 Armoury Crate 组件"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let rep = Reporter::new(&app, "drivers");
        let s = settings::load();
        match restore_point_first(&s, skip_restore_point, &rep, &tr!("修复 Armoury Crate 组件")) {
            Ok(restore_point) => ArmouryOutcome { confirm: None, restore_point, results: armoury::repair(&ids, s.defender_scan, &rep) },
            Err(m) => ArmouryOutcome { confirm: Some(m), restore_point: String::new(), results: vec![] },
        }
    })
    .await
}

/// Uninstall optional lighting parts of Armoury Crate that never found a device (lighting.rs). `confirmed`: the
/// user was told which ones and that ASUS's lighting service restarts, and clicked 卸载.
#[tauri::command]
async fn armoury_clean(app: AppHandle, state: State<'_, AppState>, ids: Vec<String>, confirmed: bool, skip_restore_point: bool) -> Result<ArmouryOutcome, String> {
    need_admin()?;
    if !confirmed {
        return Err("not confirmed".into());
    }
    let guard = begin(&state, tr!("卸载灯光组件"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let rep = Reporter::new(&app, "drivers");
        match restore_point_first(&settings::load(), skip_restore_point, &rep, &tr!("卸载灯光组件")) {
            Ok(restore_point) => ArmouryOutcome { confirm: None, restore_point, results: armoury::clean(&ids, &rep) },
            Err(m) => ArmouryOutcome { confirm: Some(m), restore_point: String::new(), results: vec![] },
        }
    })
    .await
}

/// 卸载 on the installed-programs list: the program's own uninstaller with its window (uninstall.rs).
#[tauri::command]
async fn uninstall_app(app: AppHandle, state: State<'_, AppState>, target: uninstall::Target) -> Result<uninstall::Uninstalled, String> {
    let guard = begin(&state, tr!("卸载软件"))?;
    blocking(move || {
        let _g = guard;
        uninstall::uninstall(&target, &Reporter::new(&app, "uninstall"))
    })
    .await?
}

/// 商店应用 on the 卸载软件 page: this account's app packages (storeapps.rs).
#[tauri::command]
async fn scan_store_apps() -> Result<storeapps::StoreScan, String> {
    blocking(storeapps::scan).await?
}

/// Removes one of them. `confirmed`: the user was told that Windows removes it at once, with its data,
/// and clicked 卸载. `item` is the page's id for the row.
#[tauri::command]
async fn remove_store_app(app: AppHandle, state: State<'_, AppState>, family: String, item: String, confirmed: bool) -> Result<String, String> {
    let guard = begin(&state, tr!("卸载软件"))?;
    blocking(move || {
        let _g = guard;
        storeapps::remove(&family, confirmed, &item, &Reporter::new(&app, "uninstall"))
    })
    .await?
}

/// 系统精简: the apps a new Windows brings along (debloat.rs).
#[tauri::command]
async fn scan_debloat() -> Result<debloat::DebloatScan, String> {
    blocking(debloat::scan).await?
}

/// Removes the ticked ones. `confirmed`: the user has read the list of what goes, with its data, and
/// clicked 移除.
#[tauri::command]
async fn run_debloat(app: AppHandle, state: State<'_, AppState>, ids: Vec<String>, confirmed: bool) -> Result<Vec<debloat::Removed>, String> {
    let guard = begin(&state, tr!("系统精简"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        debloat::run(&ids, confirmed, &Reporter::new(&app, "debloat"))
    })
    .await?
}

/// 卸载残留 on the 卸载软件 page: what the programs RigWise uninstalled left behind (leftovers.rs).
#[tauri::command]
async fn scan_leftovers() -> Result<Vec<leftovers::LeftoverSet>, String> {
    blocking(leftovers::scan).await
}

#[derive(Serialize)]
struct LeftoverOutcome {
    confirm: Option<String>,
    restore_point: String,
    result: Option<leftovers::CleanResult>,
}

/// Remove the ticked leftovers of one program. Registry items, tasks and services get a restore
/// point first, as the registry page does (`registry`: the window says whether any are ticked).
#[tauri::command]
async fn clean_leftovers(app: AppHandle, state: State<'_, AppState>, key: String, ids: Vec<String>, skip_restore_point: bool) -> Result<LeftoverOutcome, String> {
    let guard = begin(&state, tr!("清理卸载残留"))?;
    blocking(move || {
        let _g = guard;
        let s = settings::load();
        let rep = Reporter::new(&app, "leftovers");
        let mut rp_msg = String::new();
        let mut confirm: Option<String> = None;
        // asked by `clean` only when what is still found includes registry items, tasks, services or drivers
        let res = leftovers::clean(&key, &ids, &rep, &mut || {
            if !s.restore_point || skip_restore_point {
                return true;
            }
            if !util::is_admin() {
                confirm = Some(tr!("现在是普通权限，没法创建系统还原点。每一项注册表删除前都会先导出 .reg 备份（可以在“注册表”页还原），文件夹会移到回收站。仍然继续吗？（以管理员身份重新打开就能同时创建还原点）"));
                return false;
            }
            rep.send("restore", "restore", &tr!("正在创建系统还原点…"));
            let rp = system::create_restore_point(&tr!("RigWise 清理卸载残留之前"), &rep);
            if !rp.ok {
                confirm = Some(rp.message);
                return false;
            }
            rp_msg = rp.message;
            true
        })?;
        Ok(match res {
            Some(r) => LeftoverOutcome { confirm: None, restore_point: rp_msg, result: Some(r) },
            None => LeftoverOutcome { confirm, restore_point: String::new(), result: None },
        })
    })
    .await?
}

/// 不用了 on a program's leftovers: stop looking for them.
#[tauri::command]
fn forget_leftovers(key: String) {
    leftovers::forget(&key);
}

#[derive(Serialize)]
struct SwitchOutcome {
    confirm: Option<String>,
    restore_point: String,
    result: Option<orphans::Switched>,
}

/// 停用 on ASUS's leftovers (orphans.rs): the services stay, but Windows starts them no more.
/// `confirmed`: the user has read which ones and clicked 停用.
#[tauri::command]
async fn disable_orphans(app: AppHandle, state: State<'_, AppState>, confirmed: bool, skip_restore_point: bool) -> Result<SwitchOutcome, String> {
    let guard = begin(&state, tr!("停用残留的服务"))?;
    blocking(move || {
        let _g = guard;
        let rep = Reporter::new(&app, "leftovers");
        let (mut confirm, mut rp_msg) = (None, String::new());
        let result = orphans::disable(confirmed, &mut || {
            if !settings::load().restore_point || skip_restore_point {
                return true;
            }
            rep.send("restore", "restore", &tr!("正在创建系统还原点…"));
            let rp = system::create_restore_point(&tr!("RigWise 停用残留的服务之前"), &rep);
            if rp.ok {
                rp_msg = rp.message;
            } else {
                confirm = Some(rp.message);
            }
            rp.ok
        })?;
        Ok(SwitchOutcome { confirm, restore_point: rp_msg, result })
    })
    .await?
}

/// 恢复启用: they start again as before.
#[tauri::command]
async fn enable_orphans(state: State<'_, AppState>) -> Result<orphans::Switched, String> {
    let guard = begin(&state, tr!("恢复残留的服务"))?;
    blocking(move || {
        let _g = guard;
        orphans::enable()
    })
    .await?
}

/// The Armoury Crate card's button: the 卸载残留 card shows them again after 不用了.
#[tauri::command]
fn show_orphans() {
    orphans::hide(false);
}

/// 安装 on a peripheral card (guide.rs): a brand app with a checked signer that isn't installed yet.
#[tauri::command]
async fn install_peripheral_app(app: AppHandle, state: State<'_, AppState>, id: String, task: Option<String>) -> Result<String, String> {
    // progress goes to the page that started it: the driver page's peripheral cards or the disk cards
    let task = if task.as_deref() == Some("disks") { "disks" } else { "drivers" };
    let guard = begin(&state, tr!("安装外设配套软件"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        guide::install(&id, &settings::load(), &Reporter::new(&app, task))
    })
    .await?
}

/// 另装 on the software page: a newer major version of an installed program that winget keeps as
/// its own package (apps.rs `NewMajor`, Python), only one the last scan offered.
#[tauri::command]
async fn install_new_major(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<String, String> {
    let m = state.apps.lock().map_err(|_| tr!("内部错误"))?.new_majors.iter().find(|m| m.id == id).cloned().ok_or_else(|| tr!("找不到这个软件了，请重新扫描"))?;
    let guard = begin(&state, tr!("安装软件"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        apps::install_major(&m, &settings::load(), &Reporter::new(&app, "apps"))
    })
    .await?
}

#[tauri::command]
fn open_settings(page: String) -> Result<(), String> {
    const ALLOWED: &[&str] = &["windowsupdate", "windowsupdate-history", "recovery", "network-status", "dateandtime", "storagesense", "windowsupdate-options", "store-updates", "appsfeatures", "display", "windowsupdate-optionalupdates"];
    if !ALLOWED.contains(&page.as_str()) {
        return Err(tr!("不支持的设置页"));
    }
    let target = if page == "store-updates" { "ms-windows-store://downloadsandupdates".to_string() } else { format!("ms-settings:{page}") };
    let _ = std::process::Command::new("explorer.exe").env_remove("WEBVIEW2_USER_DATA_FOLDER").arg(target).spawn();
    Ok(())
}

// ------------------------------------------------------------------ junk

#[tauri::command]
async fn scan_junk() -> Result<Vec<cleanup::JunkItem>, String> {
    blocking(|| cleanup::scan(&settings::load())).await
}

#[tauri::command]
async fn clean_junk(app: AppHandle, state: State<'_, AppState>, ids: Vec<String>) -> Result<Vec<cleanup::CleanResult>, String> {
    let guard = begin(&state, tr!("清理垃圾"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        let rep = Reporter::new(&app, "junk");
        cleanup::clean(&ids, &settings::load(), &rep)
    })
    .await
}

// ------------------------------------------------------------------ registry

#[derive(Serialize)]
struct RegOutcome {
    confirm: Option<String>,
    restore_point: String,
    result: Option<registry::RegFixResult>,
}

#[tauri::command]
async fn scan_registry(state: State<'_, AppState>) -> Result<Vec<registry::RegIssue>, String> {
    let cache = state.registry.clone();
    blocking(move || {
        let r = registry::scan(&settings::load());
        if let Ok(mut c) = cache.lock() {
            // what `fix_registry` may delete
            *c = r.iter().filter(|i| !i.ignored).cloned().collect();
        }
        r
    })
    .await
}

#[tauri::command]
async fn fix_registry(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    skip_restore_point: bool,
) -> Result<RegOutcome, String> {
    let guard = begin(&state, tr!("修复注册表"))?;
    let issues: Vec<registry::RegIssue> = state
        .registry
        .lock()
        .map_err(|_| tr!("内部错误"))?
        .iter()
        .filter(|i| ids.contains(&i.id))
        .cloned()
        .collect();
    let needs_admin = issues.iter().any(|i| i.key.starts_with("HKEY_LOCAL_MACHINE"));
    if needs_admin && !util::is_admin() {
        return Err("NEED_ADMIN".into());
    }
    blocking(move || {
        let _g = guard;
        let s = settings::load();
        let rep = Reporter::new(&app, "registry");
        let mut rp_msg = String::new();
        if s.restore_point && !skip_restore_point && !util::is_admin() {
            // Creating a restore point needs admin rights: ask before touching the registry without one.
            return RegOutcome {
                confirm: Some(tr!("现在是普通权限，没法创建系统还原点。每一项删除前都会先导出 .reg 备份，可以在本页随时还原。仍然继续吗？（以管理员身份重新打开就能同时创建还原点）")),
                restore_point: String::new(),
                result: None,
            };
        }
        if s.restore_point && !skip_restore_point {
            rep.send("restore", "restore", &tr!("正在创建系统还原点…"));
            let rp = system::create_restore_point(&tr!("RigWise 修复注册表之前"), &rep);
            if !rp.ok {
                return RegOutcome { confirm: Some(rp.message), restore_point: String::new(), result: None };
            }
            rp_msg = rp.message;
        }
        let res = registry::fix(&issues, &rep);
        RegOutcome { confirm: None, restore_point: rp_msg, result: Some(res) }
    })
    .await
}

// ------------------------------------------------------------------ disk space

#[tauri::command]
async fn space_drives() -> Result<Vec<space::Drive>, String> {
    blocking(space::drives).await
}

/// List a whole fixed drive (read-only); "space-progress" events while it runs.
#[tauri::command]
async fn space_scan(app: AppHandle, root: String) -> Result<space::Summary, String> {
    blocking(move || {
        space::scan(&root, |p| {
            let _ = tauri::Emitter::emit(&app, "space-progress", p);
        })
    })
    .await?
}

/// 不等了, beside the progress of a restore point: the window then asks whether to go on without one.
#[tauri::command]
fn stop_restore_point() {
    system::stop_restore_point();
}

#[tauri::command]
fn space_cancel() {
    space::cancel();
}

#[tauri::command]
async fn space_children(path: String) -> Result<space::View, String> {
    blocking(move || space::children(&path)).await?
}

#[tauri::command]
fn space_reveal(path: String) -> Result<String, String> {
    space::reveal(&path)
}

// ------------------------------------------------------------------ files an unexpected shutdown left empty

/// Checks the unexpected shutdowns of the last 30 days not checked yet (read-only, elevated only)
/// and reports files they left holding only zero bytes.
#[tauri::command]
async fn crash_files() -> Result<crashfiles::Report, String> {
    blocking(crashfiles::check).await
}

#[tauri::command]
async fn crash_files_delete(state: State<'_, AppState>, paths: Vec<String>) -> Result<crashfiles::Deleted, String> {
    let guard = begin(&state, tr!("删除损坏的文件"))?;
    blocking(move || {
        let _g = guard;
        crashfiles::delete(&paths)
    })
    .await?
}

#[tauri::command]
async fn crash_files_dismiss(boot_ms: i64) -> Result<(), String> {
    blocking(move || crashfiles::dismiss(boot_ms)).await?
}

#[tauri::command]
fn crash_files_reveal(path: String) -> Result<String, String> {
    crashfiles::reveal(&path)
}

/// 显示 on a leftover note after an uninstall: the program folder the uninstaller didn't empty.
#[tauri::command]
fn uninstall_reveal(path: String) -> Result<String, String> {
    uninstall::reveal(&path)
}

// ------------------------------------------------------------------ startup items

#[tauri::command]
async fn scan_startup() -> Result<startup::Scan, String> {
    blocking(startup::scan).await
}

#[derive(Serialize)]
struct StartupOutcome {
    confirm: Option<String>,
    restore_point: String,
    results: Vec<startup::ChangeResult>,
}

#[tauri::command]
async fn apply_startup(
    app: AppHandle,
    state: State<'_, AppState>,
    changes: Vec<startup::Change>,
    skip_restore_point: bool,
) -> Result<StartupOutcome, String> {
    let guard = begin(&state, tr!("更改开机启动"))?;
    if startup::needs_admin(&changes) && !util::is_admin() {
        return Err("NEED_ADMIN".into());
    }
    blocking(move || {
        let _g = guard;
        let s = settings::load();
        let rep = Reporter::new(&app, "startup");
        // only this user's own entries without admin rights: switching them back is enough of a way back
        let mut rp = String::new();
        if util::is_admin() && startup::restore_point_due() {
            match restore_point_first(&s, skip_restore_point, &rep, &tr!("更改开机启动")) {
                Ok(m) => rp = m,
                Err(m) => return StartupOutcome { confirm: Some(m), restore_point: String::new(), results: vec![] },
            }
            startup::restore_point_done();
        }
        let results = startup::apply(&changes, &rep);
        StartupOutcome { confirm: None, restore_point: rp, results }
    })
    .await
}

#[tauri::command]
fn list_reg_backups() -> Vec<registry::Backup> {
    registry::backups()
}

#[tauri::command]
async fn restore_reg_backup(state: State<'_, AppState>, name: String) -> Result<String, String> {
    let guard = begin(&state, tr!("还原注册表"))?;
    blocking(move || {
        let _g = guard;
        registry::restore(&name)
    })
    .await?
}

// ------------------------------------------------------------------ logs / folders

#[tauri::command]
fn read_log() -> String {
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let p = util::sub_dir("logs").join(format!("{today}.log"));
    let txt = std::fs::read_to_string(p).unwrap_or_default();
    let lines: Vec<&str> = txt.lines().collect();
    let start = lines.len().saturating_sub(400);
    lines[start..].join("\n")
}

#[tauri::command]
fn open_folder(which: String) {
    let p = match which.as_str() {
        "logs" => util::sub_dir("logs"),
        "backups" => util::sub_dir("backups"),
        "stick" => portable::root().unwrap_or_else(util::data_dir),
        _ => util::data_dir(),
    };
    util::open_folder(&p);
}

#[tauri::command]
fn open_windows_update() {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer.exe").env_remove("WEBVIEW2_USER_DATA_FOLDER")
        .arg("ms-settings:windowsupdate")
        .creation_flags(0)
        .spawn();
}

// ------------------------------------------------------------------ hardware, monitoring, benchmarks

static HW: Mutex<Option<hw::HwInfo>> = Mutex::new(None);

#[tauri::command]
async fn hw_info() -> Result<hw::HwInfo, String> {
    blocking(|| {
        startup_guard::step("hardware");
        let h = hw::info();
        if let Ok(mut g) = HW.lock() {
            *g = Some(h.clone());
        }
        h
    })
    .await
}

// ------------------------------------------------------------------ PawnIO (ring-0 driver)

#[tauri::command]
async fn ring0_status() -> Result<ring0::Status, String> {
    blocking(ring0::status).await
}

#[tauri::command]
async fn ring0_resume() -> Result<ring0::Status, String> {
    blocking(|| {
        ring0::resume();
        ring0::status()
    })
    .await
}

#[tauri::command]
async fn ring0_install(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let guard = begin(&state, tr!("安装 PawnIO 驱动"))?;
    util::log(&tr!("用户确认安装 PawnIO 驱动"));
    blocking(move || {
        let _g = guard;
        let r = ring0::install(&Reporter::new(&app, "pawnio"));
        let m = match &r { Ok(m) => m.clone(), Err(e) => tr!("失败：{e}", e) };
        util::log(&tr!("安装 PawnIO：{m}", m));
        r
    })
    .await?
}

#[tauri::command]
async fn ring0_uninstall(app: AppHandle, state: State<'_, AppState>) -> Result<String, String> {
    let guard = begin(&state, tr!("卸载 PawnIO 驱动"))?;
    util::log(&tr!("用户确认卸载 PawnIO 驱动"));
    blocking(move || {
        let _g = guard;
        let r = ring0::uninstall(&Reporter::new(&app, "pawnio"));
        let m = match &r { Ok(m) => m.clone(), Err(e) => tr!("失败：{e}", e) };
        util::log(&tr!("卸载 PawnIO：{m}", m));
        r
    })
    .await?
}

/// Save the raw register dump and show it in Explorer.
#[tauri::command]
async fn ring0_diagnostics() -> Result<String, String> {
    blocking(|| {
        let p = ring0::save_diagnostics()?;
        let _ = std::process::Command::new("explorer.exe").env_remove("WEBVIEW2_USER_DATA_FOLDER").arg(format!("/select,{}", p.display())).spawn();
        Ok(p.to_string_lossy().to_string())
    })
    .await?
}

/// Re-read SPD (it is cached after the first read) and the live timings.
#[tauri::command]
async fn ring0_refresh() -> Result<hw::Ring0Hw, String> {
    blocking(|| {
        let _ = spd::modules(true);
        let r = hw::ring0_info();
        if let Ok(mut g) = HW.lock() {
            if let Some(h) = g.as_mut() {
                h.ring0 = r.clone();
            }
        }
        r
    })
    .await
}

#[tauri::command]
async fn hw_tips(overclock: bool) -> Result<Vec<tips::Tip>, String> {
    blocking(move || {
        let mut h = cached_hw();
        h.cpu_recent = sensors::recent_cpu_power();
        tips::tips(&h, overclock)
    })
    .await
}

/// The hardware read of this run (a new one if there is none yet), with the clock peaks the live monitor
/// has measured since then.
fn cached_hw() -> hw::HwInfo {
    let mut g = HW.lock().unwrap_or_else(|e| e.into_inner());
    let h = g.get_or_insert_with(hw::info);
    hw::refresh_peaks(h);
    hw::refresh_fans(h);
    h.clone()
}

/// The graphics fans' control mode and fan programs read again (`hw::refresh_fans`) into this run's
/// hardware read; the new state when it changed, for the window to update the fan row and the tips.
#[tauri::command]
async fn hw_fans() -> Result<Option<hw::FanState>, String> {
    blocking(|| {
        let mut g = HW.lock().unwrap_or_else(|e| e.into_inner());
        let h = g.as_mut()?;
        hw::refresh_fans(h).then(|| hw::FanState::of(h))
    })
    .await
}

/// The highest P- and E-core clocks measured since start (one value for CPUs without core types), for
/// the hardware page to see whether its tips name an outdated peak.
#[tauri::command]
fn clock_peaks() -> (u32, u32) {
    (clock::peak("P"), clock::peak("E"))
}

#[tauri::command]
async fn measure_clocks() -> Result<Vec<clock::CoreClock>, String> {
    blocking(|| clock::measure_all(60)).await
}

fn desktop_dir() -> std::path::PathBuf {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None) {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            if !s.is_empty() {
                return s.into();
            }
        }
    }
    std::path::PathBuf::from(util::env("USERPROFILE")).join("Desktop")
}

#[tauri::command]
async fn export_report() -> Result<String, String> {
    blocking(pc_report).await?
}

/// The report about this PC, as a file: also without a window (`portable::without_window`).
fn pc_report() -> Result<String, String> {
    {
        let mut h = cached_hw();
        let private = feedback::Private::here(&h);
        h.cpu_recent = sensors::recent_cpu_power();
        hw::refresh_memory(&mut h.memory);
        let scan = disk::scan(&Reporter::silent("disks"));
        // people post this file in forums: the computer's name stays out of it, and `scrub` takes the
        // user name out of whatever else holds it
        h.os.computer.clear();
        let mut text = hw::report(&h, &scan.disks);
        if !scan.error.is_empty() {
            text.push_str(&format!("\n  {}: {}\n", tr!("没读到"), tr!("硬盘列表")));
        }
        // "good" tips are not suggestions: leave them out, and the heading too when nothing is left
        let t: Vec<_> = tips::tips(&h, false).into_iter().filter(|x| x.level != "good").collect();
        if !t.is_empty() {
            text.push_str(&format!("\n{}\n", tr!("建议")));
            for x in &t {
                text.push_str(&format!("  · [{}] {}\n", x.area, x.title));
            }
        }
        let problems = system::wmi().and_then(|w| system::problem_devices(&w));
        match &problems {
            Ok(all) if all.is_empty() => {}
            Ok(all) => {
                text.push_str(&format!("\n{}\n", tr!("有问题的设备")));
                for p in all {
                    text.push_str(&format!("  · {}: {}\n", p.name, tr!("{meaning}（代码 {code}）", meaning = p.meaning, code = p.code)));
                }
            }
            Err(_) => text.push_str(&format!("\n  {}: {}\n", tr!("没读到"), tr!("设备列表"))),
        }
        save_to_desktop(&tr!("电脑配置报告"), &feedback::scrub(&text, &private))
    }
}

/// A text file on the desktop (UTF-8 with BOM, CRLF, so Notepad and WeChat show it right), shown
/// in Explorer; returns its path.
fn save_to_desktop(name: &str, text: &str) -> Result<String, String> {
    let folder = portable::reports_dir().unwrap_or_else(desktop_dir);
    let path = folder.join(format!("{name}_{}.txt", chrono::Local::now().format("%Y%m%d_%H%M%S")));
    let mut bytes = "\u{feff}".as_bytes().to_vec();
    bytes.extend_from_slice(text.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes());
    std::fs::write(&path, bytes).map_err(|e| tr!("保存失败：{e}", e))?;
    let _ = std::process::Command::new("explorer.exe").env_remove("WEBVIEW2_USER_DATA_FOLDER").arg(format!("/select,{}", path.display())).spawn();
    Ok(path.to_string_lossy().to_string())
}

#[derive(Serialize)]
struct FeedbackReport {
    text: String,
    version: String,
    /// processor · board · graphics, for the issue form's hardware field
    hardware: String,
    windows: String,
}

/// The feedback center's diagnostic report (feedback.rs), shown in the window before anything is
/// copied or saved. Read-only: the same reads as the hardware page, the disk page and the ring-0
/// diagnostics file. `short`: the page for a forum post instead (`feedback::forum`).
#[tauri::command]
async fn feedback_report(app: AppHandle, short: Option<bool>) -> Result<FeedbackReport, String> {
    let short = short.unwrap_or(false);
    blocking(move || {
        let mut h = cached_hw();
        // the drives and the first seconds of readings take a few seconds each
        let (scan, snap) = std::thread::scope(|s| {
            let scan = s.spawn(|| disk::scan(&Reporter::silent("disks")));
            let snap = sensors::sample_for_report(&app);
            (scan.join().unwrap_or_else(|_| disk::DiskScan { error: "?".into(), ..Default::default() }), snap)
        });
        h.cpu_recent = sensors::recent_cpu_power();
        hw::refresh_memory(&mut h.memory);
        let tips = tips::tips(&h, false);
        let problems = system::wmi().and_then(|w| system::problem_devices(&w));
        let unread: Vec<String> = [(!scan.error.is_empty(), tr!("硬盘列表")), (problems.is_err(), tr!("设备列表"))].into_iter().filter(|x| x.0).map(|x| x.1).collect();
        let problems = problems.unwrap_or_default();
        // the raw registers and Defender's state are only in the long report
        let ring0 = if short { String::new() } else { ring0::diagnostics() };
        let safety = (!short).then(defender::status);
        let settings = settings::load();
        let private = feedback::Private::here(&h);
        let parts = feedback::Parts { hw: &h, disks: &scan.disks, tips: &tips, problems: &problems, unread: &unread, snap: snap.as_ref(), ring0: &ring0, admin: util::is_admin(), settings: &settings, safety: safety.as_ref() };
        let windows = feedback::scrub(&format!("{} {} (Build {}, {})", h.os.name, h.os.version, h.os.build, h.os.arch), &private);
        Ok(FeedbackReport { text: if short { feedback::forum(&parts, &private) } else { feedback::report(&parts, &private) }, version: env!("CARGO_PKG_VERSION").to_string(), hardware: feedback::summary(&h, &private), windows })
    })
    .await?
}

/// Save the report the window showed (feedback_report) to the desktop.
#[tauri::command]
async fn save_feedback_report(text: String, short: Option<bool>) -> Result<String, String> {
    blocking(move || save_to_desktop(&if short.unwrap_or(false) { tr!("机灵求助报告") } else { tr!("机灵诊断报告") }, &text)).await?
}

#[tauri::command]
fn sensors_start(app: AppHandle) {
    sensors::start(&app);
}

#[tauri::command]
fn sensors_stop() {
    sensors::stop();
}

/// The newest sample without the process list (null when nothing measured in the last seconds).
#[tauri::command]
fn sensors_latest() -> Option<sensors::Snapshot> {
    sensors::latest()
}

/// Memory in use now, as Task Manager counts it: [in use, total] in bytes (the hardware page's 已用).
#[tauri::command]
fn memory_in_use() -> Option<(u64, u64)> {
    sensors::memory_now()
}

/// Curves of the last `span` seconds: 1-second slots up to 10 minutes, else 1-minute ones.
#[tauri::command]
fn sensors_history(span: u64, keys: Vec<String>) -> sensors::History {
    sensors::history(span, &keys)
}

/// The tray panel laid itself out: give its window that height and put it above the icon.
#[tauri::command]
fn flyout_fit(app: AppHandle, height: f64) {
    tray::fit(&app, height);
}

#[tauri::command]
fn sensors_reset() {
    sensors::reset();
}

#[tauri::command]
fn sensors_probe(on: bool) {
    let _ = sensors::set_probe(on);
}

#[tauri::command]
fn sensors_log(app: AppHandle, on: bool, power: Option<bool>) -> Result<String, String> {
    sensors::set_logging(&app, on, power.unwrap_or(false))
}

#[tauri::command]
fn open_sensor_logs() {
    util::open_folder(&util::sub_dir("sensor-logs"));
}

#[tauri::command]
async fn kill_process(pid: u32, name: String) -> Result<(), String> {
    blocking(move || {
        let r = procs::kill(pid, &name);
        util::log(&tr!("结束进程 {name}（{pid}）：{result}", name, pid, result = if r.is_ok() { tr!("成功") } else { tr!("失败") }));
        r
    })
    .await?
}

#[derive(serde::Serialize)]
struct DriveInfo {
    letter: String,
    label: String,
    free: u64,
    total: u64,
}

#[tauri::command]
fn list_drives() -> Vec<DriveInfo> {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
    let mask = unsafe { GetLogicalDrives() };
    let mut out = vec![];
    for i in 0..26u32 {
        if mask >> i & 1 == 0 {
            continue;
        }
        let letter = format!("{}:", (b'A' + i as u8) as char);
        let root = windows::core::HSTRING::from(format!("{letter}\\"));
        // 3 = fixed disk
        if unsafe { GetDriveTypeW(&root) } != 3 {
            continue;
        }
        let mut name = [0u16; 128];
        let _ = unsafe { GetVolumeInformationW(&root, Some(&mut name), None, None, None, None) };
        let label = String::from_utf16_lossy(&name).trim_end_matches('\0').to_string();
        if let Some((free, total)) = util::free_space(&letter) {
            out.push(DriveInfo { letter, label, free, total });
        }
    }
    out
}

#[tauri::command]
async fn bench_disk(app: AppHandle, state: State<'_, AppState>, drive: String, size_mb: u64, secs: u64) -> Result<bench::DiskBench, String> {
    let guard = begin(&state, tr!("跑分"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        bench::disk(&drive, size_mb, secs, &Reporter::new(&app, "bench"))
    })
    .await?
}

#[tauri::command]
async fn bench_memory(app: AppHandle, state: State<'_, AppState>) -> Result<bench::MemBench, String> {
    let guard = begin(&state, tr!("跑分"))?;
    blocking(move || {
        let _g = guard;
        bench::memory(&Reporter::new(&app, "bench"))
    })
    .await
}

#[tauri::command]
async fn bench_cpu(app: AppHandle, state: State<'_, AppState>) -> Result<bench::CpuBench, String> {
    let guard = begin(&state, tr!("跑分"))?;
    blocking(move || {
        let _g = guard;
        bench::cpu(&Reporter::new(&app, "bench"))
    })
    .await
}

#[tauri::command]
fn bench_cancel() {
    bench::CANCEL.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[tauri::command]
async fn stress_cpu(app: AppHandle, state: State<'_, AppState>, minutes: u64, avx: bool) -> Result<stress::Status, String> {
    let guard = begin(&state, tr!("稳定性测试"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        stress::cpu(&app, minutes, avx)
    })
    .await
}

#[tauri::command]
async fn stress_memory(app: AppHandle, state: State<'_, AppState>, size_mb: u64, minutes: u64, gentle: bool) -> Result<stress::Status, String> {
    let guard = begin(&state, tr!("稳定性测试"))?;
    blocking(move || {
        let _g = guard;
        let _awake = util::KeepAwake::new();
        use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut st = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let avail = if unsafe { GlobalMemoryStatusEx(&mut st) }.is_ok() { st.ullAvailPhys } else { 2 << 30 };
        // leave about 1.5 GB (or 20 %) to Windows so nothing gets pushed to the page file;
        // a fixed size from the menu is capped to the same limit
        let safe = (avail.saturating_sub((1536u64 << 20).max(st.ullTotalPhys / 5)) >> 20).max(256);
        let size = if size_mb > 0 { size_mb.min(safe) } else { safe };
        stress::memory(&app, size, minutes, gentle)
    })
    .await
}

#[tauri::command]
fn stress_stop() {
    stress::STOP.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[tauri::command]
fn windows_memory_diagnostic() -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::w;
    // mdsched.exe asks for administrator rights itself (Windows shows the UAC prompt)
    let r = unsafe { ShellExecuteW(None, w!("open"), w!("mdsched.exe"), None, None, SW_SHOWNORMAL) };
    if r.0 as isize > 32 { Ok(()) } else { Err(tr!("没能打开 Windows 内存诊断")) }
}

/// Development build only: it is a console program, so `tauri dev` can show its output. Started
/// outside a terminal (以管理员身份重新打开, or a double-click), Windows gives it an empty black
/// console window of its own; close that one. A console shared with a terminal is kept.
#[cfg(debug_assertions)]
fn drop_own_console() {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList, SetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    let mut ids = [0u32; 2];
    // 1 = no other process (no terminal) is attached: the console was made just for us
    if unsafe { GetConsoleProcessList(&mut ids) } == 1 {
        let _ = unsafe { FreeConsole() };
        // The standard handles still point at the freed console. Children started with inherited
        // stdio (Explorer for folders, settings pages, vendor tools) would then fail with
        // ERROR_NOT_SUPPORTED (os error 50); empty handles are what a release (GUI) build has.
        for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let _ = unsafe { SetStdHandle(h, HANDLE::default()) };
        }
    }
}

/// `RigWise.exe --install-pawnio`: run by the installer (already elevated, no window) when the user
/// ticked PawnIO on its optional-components page, or passed /INSTALLPAWNIO to a silent install.
/// Same path as the 设置 page: official GitHub release, SHA-256 and signer check, then the official
/// setup with -install -silent. Exit code: 0 installed and running, 3010 installed but needs a
/// restart, 1 failed (the reason is in the log).
fn install_pawnio_for_setup() -> i32 {
    util::log(&tr!("安装程序请求安装 PawnIO 驱动（安装向导里勾选了，或者命令行用了 /INSTALLPAWNIO）"));
    match ring0::install(&progress::Reporter::silent("pawnio")) {
        Ok(msg) => {
            util::log(&tr!("安装 PawnIO：{msg}", msg));
            if ring0::status().state == "ready" { 0 } else { 3010 }
        }
        Err(e) => {
            util::log(&tr!("安装 PawnIO 失败：{e}", e));
            1
        }
    }
}

/// WebView2 takes these environment variables over what the app asks for: one opens a debugging
/// port that any local program can use to drive the window (`WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS`,
/// checked 2026-12-16 on a release build), others load the browser from any folder, pick a per-user
/// preview runtime or attach a script debugger. Any normal-rights program can put them into the
/// user's environment (`HKCU\Environment`), which the elevated copy gets too, so they would hand it
/// the admin window. Every `WEBVIEW2_*` variable is therefore ignored; the admin copy sets its own
/// data folder further down.
fn webview_overrides(names: impl Iterator<Item = std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    names.filter(|n| n.to_string_lossy().to_ascii_uppercase().starts_with("WEBVIEW2_")).collect()
}

/// Drops the variables above and returns their names (for the log, once it is set up).
fn drop_webview_overrides() -> Vec<String> {
    let names = webview_overrides(std::env::vars_os().map(|(k, _)| k));
    for n in &names {
        // SAFETY: called first thing in run(), before Tauri or any other thread starts.
        unsafe { std::env::remove_var(n) };
    }
    names.iter().map(|n| n.to_string_lossy().into_owned()).collect()
}

/// The .NET runtime reads these from the environment when it starts: a profiler or a start-up hook,
/// which is any DLL, loaded into every .NET process (`COR_ENABLE_PROFILING` / `COR_PROFILER_PATH`,
/// `CORECLR_…`, `DOTNET_STARTUP_HOOKS`), or another folder to load the runtime from (`DOTNET_ROOT`).
/// Windows PowerShell is a .NET program, and it answers Get-AuthenticodeSignature for us. Set in
/// `HKCU\Environment`, they would reach the elevated copy and everything it starts.
/// The `ZE…_` ones are Level Zero's, which Intel's ControlLib.dll (igcl.rs) loads into RigWise itself:
/// `ZE_ENABLE_ALT_DRIVERS` names further DLLs for its loader to open.
fn dotnet_overrides(names: impl Iterator<Item = std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    names.filter(|n| ["COR_", "CORECLR_", "COMPLUS_", "DOTNET_", "ZE_", "ZEL_", "ZES_", "ZET_"].iter().any(|p| n.to_string_lossy().to_ascii_uppercase().starts_with(p))).collect()
}

/// Drops the variables above from an elevated RigWise and returns their names for the log.
fn drop_dotnet_overrides() -> Vec<String> {
    if !util::is_admin() {
        return vec![];
    }
    let names = dotnet_overrides(std::env::vars_os().map(|(k, _)| k));
    for n in &names {
        // SAFETY: called first thing in run(), before Tauri or any other thread starts.
        unsafe { std::env::remove_var(n) };
    }
    names.iter().map(|n| n.to_string_lossy().into_owned()).collect()
}

/// PowerShell 7 puts its own module folders first in `PSModulePath`, and every program started from
/// a pwsh window inherits them. Windows PowerShell 5.1, which RigWise's own commands and vendor
/// installers run, then loads pwsh's Microsoft.PowerShell.Utility and has no `Get-FileHash`: on
/// 2026-12-17 (AERO 15, debug app started from pwsh) Intel's gfx_win_101.7095.exe, whose wrapper
/// script hashes the 215 files it unpacked, stopped with "the file integrity check failed" (exit
/// 1001) for that reason alone (reproduced: with pwsh's path 215 of 215 hashes missing, without it
/// a match). pwsh drops its folders itself when it starts powershell.exe; RigWise does the same at
/// start for everything it runs, and only those: `<Program Files>\PowerShell\…` (the install, its
/// `7\Modules`), the Microsoft Store copy (`WindowsApps\Microsoft.PowerShell…`) and the user's
/// `<Documents>\PowerShell\Modules`; any other folder, even one named PowerShell, stays.
/// Returns the cleaned value when anything was dropped.
fn windows_powershell_module_path(v: &str, program_files: &[String], documents: &str) -> Option<String> {
    let norm = |p: &str| p.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    let pf: Vec<String> = program_files.iter().map(|p| norm(p)).filter(|p| p.len() > 3).map(|p| format!("{p}\\powershell\\")).collect();
    let docs = norm(documents);
    let pwsh = |p: &str| {
        let p = norm(p);
        pf.iter().any(|f| p.starts_with(f.as_str()))
            || p.contains("\\windowsapps\\microsoft.powershell")
            || (docs.len() > 3 && p == format!("{docs}\\powershell\\modules"))
    };
    let all: Vec<&str> = v.split(';').filter(|p| !p.trim().is_empty()).collect();
    let kept: Vec<&str> = all.iter().copied().filter(|p| !pwsh(p)).collect();
    (kept.len() != all.len()).then(|| kept.join(";"))
}

/// The user's Documents folder (redirected to OneDrive or elsewhere, as pwsh finds it).
fn documents_dir() -> String {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Documents, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    match unsafe { SHGetKnownFolderPath(&FOLDERID_Documents, KF_FLAG_DEFAULT, None) } {
        Ok(p) => {
            let s = unsafe { p.to_string() }.unwrap_or_default();
            unsafe { CoTaskMemFree(Some(p.0 as *const core::ffi::c_void)) };
            s
        }
        Err(_) => format!("{}\\Documents", util::env("USERPROFILE")),
    }
}

/// The folders Windows itself lives in, from the system rather than from environment variables. A
/// user's variables in `HKCU\Environment` (writable by any program with normal rights) override the
/// system's and reach the elevated copy too: `ProgramData` pointed elsewhere moved the admin-only
/// folder and Defender's MpCmdRun.exe to a folder that program owns, `windir` / `SystemRoot`
/// moved expand.exe, Dism and sfc (the "SilentCleanup" trick). So run() sets them back first,
/// for RigWise and everything it starts. Returns the names that differed.
fn fix_system_paths() -> Vec<String> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW};
    use windows::Win32::UI::Shell::{
        FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesCommon, FOLDERID_ProgramFilesCommonX86, FOLDERID_ProgramFilesX86,
        KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
    };
    let dir = |f: unsafe fn(Option<&mut [u16]>) -> u32| {
        let mut b = [0u16; 260];
        let n = unsafe { f(Some(&mut b)) } as usize;
        (n > 0 && n < b.len()).then(|| String::from_utf16_lossy(&b[..n]))
    };
    let (Some(win), Some(sys)) = (dir(GetSystemWindowsDirectoryW), dir(GetSystemDirectoryW)) else { return vec![] };
    let mut changed = vec![];
    let mut set = |name: &str, value: &str| {
        if value.len() > 2 && std::env::var(name).ok().as_deref() != Some(value) {
            // SAFETY: called first thing in run(), before Tauri or any other thread starts.
            unsafe { std::env::set_var(name, value) };
            changed.push(name.to_string());
        }
    };
    // first, because the known folders below are stored as %SystemDrive%\… and expanded with them
    set("SystemDrive", &win[..2]);
    set("SystemRoot", &win);
    set("windir", &win);
    set("ComSpec", &format!("{sys}\\cmd.exe"));
    let known = |id| match unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None) } {
        Ok(p) => {
            let s = unsafe { p.to_string() }.unwrap_or_default();
            unsafe { CoTaskMemFree(Some(p.0 as *const core::ffi::c_void)) };
            s
        }
        Err(_) => String::new(),
    };
    for (id, names) in [
        (&FOLDERID_ProgramData, &["ProgramData", "ALLUSERSPROFILE"][..]),
        (&FOLDERID_ProgramFiles, &["ProgramFiles", "ProgramW6432"]),
        (&FOLDERID_ProgramFilesX86, &["ProgramFiles(x86)"]),
        (&FOLDERID_ProgramFilesCommon, &["CommonProgramFiles", "CommonProgramW6432"]),
        (&FOLDERID_ProgramFilesCommonX86, &["CommonProgramFiles(x86)"]),
    ] {
        let v = known(id);
        for n in names {
            set(n, &v);
        }
    }
    changed
}

/// Applies the above to this process (and so to everything it starts); returns the old value.
fn clean_ps_module_path() -> Option<String> {
    let old = std::env::var("PSModulePath").ok()?;
    let pf: Vec<String> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"].iter().map(|v| util::env(v)).collect();
    let new = windows_powershell_module_path(&old, &pf, &documents_dir())?;
    // SAFETY: called first thing in run(), before Tauri or any other thread starts.
    unsafe {
        if new.is_empty() {
            std::env::remove_var("PSModulePath");
        } else {
            std::env::set_var("PSModulePath", &new);
        }
    }
    Some(old)
}

/// Where the main window goes when its configured size doesn't fit the screen it opened on.
/// `outer` / `inner`: its size with and without the frame; `area`: the monitor's work area (the
/// screen without the taskbar) as x, y, width, height; all in physical pixels. Gives the inner size
/// that makes the whole window fit and the outer position that centres it in the area, or `None`
/// when it fits already.
fn fit_window(outer: (u32, u32), inner: (u32, u32), area: (i32, i32, u32, u32)) -> Option<((u32, u32), (i32, i32))> {
    let (ax, ay, aw, ah) = area;
    if aw == 0 || ah == 0 || (outer.0 <= aw && outer.1 <= ah) {
        return None;
    }
    let (ow, oh) = (outer.0.min(aw), outer.1.min(ah));
    let frame = (outer.0.saturating_sub(inner.0), outer.1.saturating_sub(inner.1));
    let size = (ow.saturating_sub(frame.0), oh.saturating_sub(frame.1));
    Some((size, centred((ow, oh), (ax, ay, aw, ah))))
}

/// The outer position that puts a window of the size `outer` into the middle of `area`.
fn centred(outer: (u32, u32), area: (i32, i32, u32, u32)) -> (i32, i32) {
    let (ax, ay, aw, ah) = area;
    (ax + (aw.saturating_sub(outer.0) / 2) as i32, ay + (ah.saturating_sub(outer.1) / 2) as i32)
}

fn work_area(m: &tauri::Monitor) -> (i32, i32, u32, u32) {
    let a = m.work_area();
    (a.position.x, a.position.y, a.size.width, a.size.height)
}

/// The configured 1240 × 820 (plus the title bar) is taller than some screens' work area, and
/// Windows then puts the window's bottom behind the taskbar, where the toasts appear: on the
/// 9800X3D's 3440 × 1440 display at 175 % (1966 × 775 logical work area, 2026-12-21) the "已经取消
/// 重启" toast never showed; 1920 × 1080 at 125 % leaves 816. So at start the window shrinks to the
/// work area and is centred in it, lowering the configured minimum size if even that doesn't fit.
/// The window is created hidden (tauri.conf.json `visible: false`) and shown after this: shrinking
/// and moving it once it was on screen left pieces of the old picture in the WebView there.
fn fit_main_window(app: &tauri::App) {
    let Some(w) = app.get_webview_window("main") else { return };
    let (Ok(Some(m)), Ok(outer), Ok(inner)) = (w.current_monitor(), w.outer_size(), w.inner_size()) else { return };
    let Some((size, pos)) = fit_window((outer.width, outer.height), (inner.width, inner.height), work_area(&m)) else { return };
    place_window(&w, &m, size, pos);
}

/// Give the main window an inner size and an outer position on the monitor `m`, lowering the configured minimum size
/// when it is larger than that.
fn place_window(w: &tauri::WebviewWindow, m: &tauri::Monitor, size: (u32, u32), pos: (i32, i32)) {
    if let Some(c) = w.config().app.windows.iter().find(|c| c.label == "main") {
        let min = |v: Option<f64>| v.map_or(0, |x| (x * m.scale_factor()).round() as u32);
        let (mw, mh) = (min(c.min_width), min(c.min_height));
        if mw > size.0 || mh > size.1 {
            let _ = w.set_min_size(Some(tauri::PhysicalSize::new(mw.min(size.0), mh.min(size.1))));
        }
    }
    let _ = w.set_size(tauri::PhysicalSize::new(size.0, size.1));
    let _ = w.set_position(tauri::PhysicalPosition::new(pos.0, pos.1));
}

/// Whether no part of a window is on any of the screens; all as x, y, width, height in physical pixels. Without a
/// screen (none connected, or Windows didn't list them) there is nowhere to put it, so it doesn't count as lost.
fn off_every_screen(window: (i32, i32, u32, u32), screens: &[(i32, i32, u32, u32)]) -> bool {
    let apart = |a: i32, al: u32, b: i32, bl: u32| i64::from(a) + i64::from(al) <= i64::from(b) || i64::from(b) + i64::from(bl) <= i64::from(a);
    !screens.is_empty() && screens.iter().all(|s| apart(window.0, window.2, s.0, s.2) || apart(window.1, window.3, s.1, s.3))
}

/// Put the main window back into the middle of the screen when it isn't minimized and yet lies on no screen.
/// On the 13900KS (0.11.2, 2026-12-31) it stood at -32000,-32000, where Windows keeps minimized windows, 237 × 56 with
/// its frame, but restored: neither the taskbar nor the tray icon brought it back. What moved it there isn't known;
/// tao alone doesn't (docs/notes/window.md). Gives whether it had to be moved.
pub(crate) fn back_on_screen(w: &tauri::WebviewWindow) -> bool {
    if w.is_minimized().unwrap_or(true) {
        return false;
    }
    let (Ok(at), Ok(outer), Ok(inner), Ok(screens)) = (w.outer_position(), w.outer_size(), w.inner_size(), w.available_monitors()) else {
        return false;
    };
    let whole = |m: &tauri::Monitor| (m.position().x, m.position().y, m.size().width, m.size().height);
    let all: Vec<_> = screens.iter().map(whole).collect();
    if !off_every_screen((at.x, at.y, outer.width, outer.height), &all) {
        return false;
    }
    let Some(m) = w.primary_monitor().ok().flatten().or_else(|| screens.into_iter().next()) else { return false };
    // its size was lost as well when it is smaller than the window can be made by hand
    let mut size = (inner.width, inner.height);
    if let Some(c) = w.config().app.windows.iter().find(|c| c.label == "main") {
        let px = |v: f64| (v * m.scale_factor()).round() as u32;
        if size.0 < px(c.min_width.unwrap_or(0.0)) || size.1 < px(c.min_height.unwrap_or(0.0)) {
            size = (px(c.width), px(c.height));
        }
    }
    let frame = (outer.width.saturating_sub(inner.width), outer.height.saturating_sub(inner.height));
    let whole_size = (size.0 + frame.0, size.1 + frame.1);
    let (size, pos) = fit_window(whole_size, size, work_area(&m)).unwrap_or_else(|| (size, centred(whole_size, work_area(&m))));
    util::log(&format!(
        "the window was on no screen ({},{} {}x{}, screens {all:?}, scale {}): back to {},{} {}x{}",
        at.x, at.y, outer.width, outer.height, m.scale_factor(), pos.0, pos.1, size.0, size.1
    ));
    place_window(w, &m, size, pos);
    true
}

/// Look a moment after the window was moved, resized or activated whether it is still on a screen: while Windows
/// minimizes or restores it, its place and its state don't fit together for an instant. One look at a time, and ten
/// seconds apart when the window was just brought back, so RigWise never wrestles with a program that keeps moving it.
fn look_for_window_soon(app: &AppHandle) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    static WAITING: AtomicBool = AtomicBool::new(false);
    static MOVED: Mutex<Option<Instant>> = Mutex::new(None);
    if WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let just = MOVED.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(10));
        std::thread::sleep(if just { Duration::from_secs(10) } else { Duration::from_millis(700) });
        WAITING.store(false, Ordering::SeqCst);
        let Some(w) = app.get_webview_window("main") else { return };
        if w.is_visible().unwrap_or(false) && back_on_screen(&w) {
            *MOVED.lock().unwrap() = Some(Instant::now());
        }
    });
}

/// The two libraries Windows' recovery environment doesn't have (build.rs has them loaded only when something in them
/// is called). By then a file of that name beside the exe would do, so everywhere else they come first, from System32.
fn load_delayed() {
    use windows::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
    for name in [windows::core::w!("pdh.dll"), windows::core::w!("msi.dll")] {
        let _ = unsafe { LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32) };
    }
}

fn rescue_mode() {
    #[cfg(debug_assertions)]
    drop_own_console();
    portable::start();
    crashlog::install();
    i18n::init();
    util::log(&format!("RigWise {} in rescue mode, recovery environment: {}, administrator: {}", env!("CARGO_PKG_VERSION"), rescue::in_recovery(), util::is_admin()));
    if let Err(e) = rescue_ui::run() {
        util::log(&format!("rescue mode: no window: {e}"));
    }
    portable::clean_up();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // first, before anything is created: what an elevated RigWise and its installers make belongs to
    // Administrators, not to the user, whatever started it (elevation.rs)
    let owner_was = elevation::own_files_to_admins();
    let dropped_env = drop_webview_overrides();
    let dropped_dotnet = drop_dotnet_overrides();
    let system_paths = fix_system_paths();
    let pwsh_modules = clean_ps_module_path();
    // A PC that doesn't start Windows any more: nothing below works in its recovery environment
    if rescue::wanted() {
        return rescue_mode();
    }
    load_delayed();
    // The installer's PawnIO page runs `RigWise.exe --install-pawnio`: a one-shot helper without a
    // window, so it takes no part in the single-instance check below.
    let setup_helper = std::env::args().skip(1).any(|a| a == "--install-pawnio");
    // The elevated app moves files in the user's profile to the Recycle Bin through a normal-rights
    // copy of itself (leftovers.rs): one-shot, no window, no single-instance check either.
    let args: Vec<String> = std::env::args().collect();
    // The same kind of helper asks Windows for administrator rights for an uninstaller that needs them
    // but that the elevated app mustn't start itself (uninstall.rs). Only as the first argument: what
    // follows it belongs to the uninstaller.
    if args.get(1).is_some_and(|a| a == elevation::ASK_ADMIN_ARG) {
        std::process::exit(elevation::ask_admin_helper(&args[2..]));
    }
    if let Some(i) = args.iter().position(|a| a == "--recycle") {
        std::process::exit(leftovers::recycle_helper(args.get(i + 1)));
    }
    // Only one copy: a second launch brings the running window to the front and quits here,
    // before any startup work (data migration, leftover sweep, scans, PawnIO).
    if !setup_helper && !instance::claim() {
        return;
    }
    #[cfg(debug_assertions)]
    drop_own_console();
    // on a USB stick: this PC's folder there, with the stick's settings
    portable::start();
    // renamed in 0.6: bring settings, logs and registry backups over from the old data folder
    util::migrate_old_data();
    crashlog::install();
    settings::start();
    i18n::init();
    if setup_helper {
        // no window to come: an error goes into the log, never into a box setup would wait for
        crashlog::window_is_up();
        // The setup helper queries driver status too. Respect an earlier suspension.
        ring0::startup_check();
        std::process::exit(install_pawnio_for_setup());
    }
    // Did the PC go down right after RigWise was opened last time? Then this start reads nothing.
    if startup_guard::recover(args.iter().skip(1).any(|a| a == "--safe-mode")) {
        instance::release();
        return;
    }
    // Administrator account: ask UAC for an elevated copy before anything else opens; "否" carries
    // on here with normal rights (the exe itself is asInvoker, see elevation.rs). The elevated copy
    // takes the single-instance lock itself, so let go of it during the hand-over.
    if elevation::ask_at_start() {
        instance::release();
        if elevation::relaunch_at_start() {
            portable::hand_over();
            return;
        }
        // declined: take the lock back (if another copy took it meanwhile, that one is in front now)
        if !instance::claim() {
            return;
        }
    }
    let admin = if util::is_admin() { tr!("是") } else { tr!("否") };
    util::log(&tr!("RigWise {version} 启动（管理员：{admin}）", version = env!("CARGO_PKG_VERSION"), admin));
    if !dropped_env.is_empty() {
        util::log(&tr!("启动时忽略了会改变窗口运行方式的环境变量：{names}", names = dropped_env.join(", ")));
    }
    if !dropped_dotnet.is_empty() {
        util::log(&format!("Environment variables of the .NET runtime or Level Zero ignored: {}", dropped_dotnet.join(", ")));
    }
    if !system_paths.is_empty() {
        util::log(&format!("Environment variables set back to Windows' own folders: {}", system_paths.join(", ")));
    }
    if let Some(old) = pwsh_modules {
        util::log(&format!("PSModulePath without PowerShell 7's folders (was: {old})"));
    }
    if let Some(old) = owner_was {
        util::log(&format!("Default owner of new files set to Administrators (was {old})"));
    }
    // from here on this start is watched: before the drives, the window, the sensors and the scans
    startup_guard::arm();
    // Leftover "PawnIO in use" marker after a crash → keep ring-0 reads off until the user says so.
    ring0::startup_check();
    // the first start after RigWise updated itself: note it and remove the downloaded installer
    updater::after_start();
    // a disk benchmark interrupted by closing the window leaves its test file behind
    if !startup_guard::holding() {
        sweep_bench_leftovers();
    }
    // An elevated and a normal window cannot share one WebView2 data folder (the elevated window
    // comes up blank while the other one is still around), so the admin instance gets its own.
    // A development build runs beside the installed app, and WebView2 refuses a data folder that
    // another process has open with other browser arguments (the debugging port below): the
    // elevated development copy quit at once while the installed 0.8.1 ran elevated (13900KS,
    // 2026-12-17). So development builds keep folders of their own.
    let webview_dir = match (util::is_admin(), cfg!(debug_assertions)) {
        (true, false) => Some("webview-admin"),
        (true, true) => Some("webview-admin-dev"),
        (false, true) => Some("webview-dev"),
        (false, false) => None,
    };
    // on a stick they lie on the PC and go with the window
    if let Some(dir) = portable::webview_dir().or_else(|| webview_dir.map(|name| util::data_dir().join(name))) {
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: still single-threaded here, before Tauri or any worker thread starts.
        unsafe { std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &dir) };
    }
    if portable::without_window(pc_report) {
        startup_guard::finish();
        instance::release();
        portable::clean_up();
        return;
    }
    // Development builds only: `--debug-port=<n>` (passed on by an admin relaunch, see
    // elevation::relaunch_elevated) or RIGWISE_DEBUG_PORT opens a local WebView2 debugging port, so a test tool can drive
    // the elevated window, which Windows keeps out of reach of normal programs. While it is open
    // any local program can control this window, so it is for supervised test runs only.
    // With RIGWISE_DEBUG_HIDDEN set as well the window stays hidden, off the screen of whoever is
    // using the PC meanwhile; the page and its scans run all the same.
    #[allow(unused_mut)]
    let mut context = tauri::generate_context!();
    // Even a hidden window takes the keyboard focus when it is made, and then swallows what the
    // person at the PC types.
    #[cfg(debug_assertions)]
    if std::env::var_os("RIGWISE_DEBUG_HIDDEN").is_some() {
        for w in context.config_mut().app.windows.iter_mut() {
            w.focus = false;
        }
    }
    #[cfg(debug_assertions)]
    if let Some(port) = std::env::args()
        .find_map(|a| a.strip_prefix("--debug-port=").and_then(|p| p.parse::<u16>().ok()))
        .or_else(|| std::env::var("RIGWISE_DEBUG_PORT").ok().and_then(|p| p.parse::<u16>().ok()))
    {
        util::log(&format!("development build: WebView2 debugging port {port} is open"));
        // These replace the webview's default arguments, so repeat them (wry's defaults).
        for w in context.config_mut().app.windows.iter_mut() {
            w.additional_browser_args =
                Some(format!("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port={port}"));
        }
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            approve_install,
            held_install,
            close_blockers,
            close_opened,
            restart_blocked_services,
            update_status,
            update_check,
            update_install,
            page_error,
            get_system_info,
            reboot_pending,
            reboot_now,
            installers_running,
            is_admin,
            relaunch_admin,
            enable_system_restore,
            busy_state,
            quit_now,
            between_steps,
            get_settings,
            settings_trouble,
            settings_trouble_seen,
            save_settings,
            shared_memory_status,
            scan_startup,
            apply_startup,
            space_drives,
            space_scan,
            stop_restore_point,
            space_cancel,
            space_children,
            space_reveal,
            crash_files,
            crash_files_delete,
            crash_files_dismiss,
            crash_files_reveal,
            uninstall_reveal,
            get_language_info,
            get_translations,
            set_language,
            set_app_ignored,
            set_tip_ignored,
            ignore_registry,
            scan_apps,
            update_apps,
            replace_app,
            stop_app_update,
            skip_driver_download,
            apps_in_use,
            apps_waiting,
            scan_drivers,
            install_drivers,
            scan_catalog_drivers,
            scan_junk,
            clean_junk,
            scan_registry,
            fix_registry,
            list_reg_backups,
            restore_reg_backup,
            read_log,
            open_folder,
            open_windows_update,
            install_windows_updates,
            wu_history,
            wu_health,
            explain_error,
            wu_action,
            wu_fix,
            catalog_install,
            run_repair,
            safety_status,
            safety_scan,
            safety_stop,
            offline_scan_check,
            offline_scan_start,
            open_windows_security,
            scan_disks,
            scan_wipe,
            wipe_disk,
            undelete_drives,
            undelete_scan,
            undelete_list,
            undelete_partitions,
            imaging_disks,
            imaging_targets,
            imaging_make,
            imaging_resume,
            imaging_show,
            undelete_save,
            scan_moving,
            undelete_cancel,
            undelete_show,
            portable_info,
            portable_sticks,
            portable_make,
            portable_show,
            portable_looks,
            install_smartctl,
            open_vendor_tool,
            install_vendor_tool,
            armoury_status,
            armoury_open,
            armoury_repair,
            armoury_clean,
            install_peripheral_app,
            install_new_major,
            uninstall_app,
            scan_store_apps,
            remove_store_app,
            scan_debloat,
            run_debloat,
            scan_leftovers,
            clean_leftovers,
            forget_leftovers,
            disable_orphans,
            enable_orphans,
            show_orphans,
            rescan_devices,
            restart_device,
            open_settings,
            hw_info,
            hw_tips,
            measure_clocks,
            clock_peaks,
            hw_fans,
            export_report,
            feedback_report,
            save_feedback_report,
            startup_held,
            startup_go_on,
            sensors_start,
            sensors_stop,
            sensors_reset,
            sensors_latest,
            memory_in_use,
            sensors_history,
            flyout_fit,
            sensors_probe,
            sensors_log,
            open_sensor_logs,
            kill_process,
            list_drives,
            bench_disk,
            bench_memory,
            bench_cpu,
            bench_cancel,
            stress_cpu,
            stress_memory,
            stress_stop,
            windows_memory_diagnostic,
            ring0_status,
            ring0_install,
            ring0_uninstall,
            ring0_diagnostics,
            ring0_refresh,
            ring0_resume,
        ])
        .setup(|app| {
            crashlog::window_is_up();
            startup_guard::window_up();
            // first: the window stays hidden until it fits the screen
            fit_main_window(app);
            if !cfg!(debug_assertions) || std::env::var_os("RIGWISE_DEBUG_HIDDEN").is_none() {
                tray::show(app.handle());
            }
            instance::listen(app.handle());
            if !portable::on() {
                tray::create(app.handle())?;
                // the installer asks a running RigWise to quit before it replaces it
                elevation::listen_for_installer(app.handle().clone(), app.state::<AppState>().busy.clone());
            }
            updater::start(app.handle().clone());
            if !startup_guard::holding() {
                start_measuring(app.handle());
            }
            Ok(())
        })
        .on_window_event(|w, e| {
            if w.label() != "main" {
                return;
            }
            match e {
                // "close to tray" setting: hide instead of quitting (the tray menu has 退出)
                tauri::WindowEvent::CloseRequested { api, .. } if !portable::on() && settings::load().close_to_tray => {
                    api.prevent_close();
                    let _ = w.hide();
                }
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    if ask_before_quit(w.app_handle()) {
                        api.prevent_close();
                    }
                }
                tauri::WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                    util::log(&format!("the screen's scale is {scale_factor} now"));
                    look_for_window_soon(w.app_handle());
                }
                tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Focused(true) => {
                    look_for_window_soon(w.app_handle());
                }
                // the tray's hidden hover panel is a window too: without this the app would stay
                // in the background after the main window closed
                tauri::WindowEvent::Destroyed => w.app_handle().exit(0),
                _ => {}
            }
        })
        .build(context)
        .expect("error while building tauri application");
    let at_exit = |_: &AppHandle, event: tauri::RunEvent| {
        if let tauri::RunEvent::Exit = event {
            sensors::finish_log();
            ring0::clean_exit();
            startup_guard::finish();
            instance::release();
        }
    };
    if portable::on() {
        let code = app.run_return(at_exit);
        portable::clean_up();
        std::process::exit(code);
    }
    app.run(at_exit);
}

/// Real scans on this PC (read-only). Run with: cargo test --lib live -- --ignored --nocapture
#[cfg(test)]
mod code_tests {
    /// winreg's own lists never end once their key has been deleted: `util::sub_keys` / `key_values`.
    #[test]
    fn registry_lists_go_through_util() {
        for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap().flatten() {
            let text = std::fs::read_to_string(f.path()).unwrap_or_default();
            let at = text.lines().position(|l| [concat!("enum_", "keys"), concat!("enum_", "values")].iter().any(|x| l.contains(x)));
            assert_eq!(at, None, "{}", f.path().display());
        }
    }

    #[test]
    fn window_fits_the_work_area() {
        // 3440 × 1440 at 175 %: 1240 × 820 logical = 2170 × 1435 inside, plus frame (14 × 7 px
        // borders, 56 px title bar); the work area is 3440 × 1356 (taskbar 84 px)
        let outer = (2170 + 14, 1435 + 56 + 7);
        let (size, pos) = super::fit_window(outer, (2170, 1435), (0, 0, 3440, 1356)).unwrap();
        assert_eq!(size, (2170, 1356 - 63)); // the whole window, frame too, is as tall as the area
        assert_eq!(pos, ((3440 - 2184) / 2, 0));
        // fits already: left where Windows put it
        assert_eq!(super::fit_window((1254, 857), (1240, 820), (0, 0, 1920, 1032)), None);
        // a second monitor to the left, too narrow and too short
        assert_eq!(super::fit_window((1254, 857), (1240, 820), (-1280, 100, 1200, 700)), Some(((1186, 663), (-1280, 100))));
        // a monitor that reports no work area changes nothing
        assert_eq!(super::fit_window((1254, 857), (1240, 820), (0, 0, 0, 0)), None);
    }

    #[test]
    fn lost_windows() {
        use super::off_every_screen as lost;
        let one = [(0, 0, 3440, 1440)];
        // as found on the 13900KS: where Windows keeps minimized windows
        assert!(lost((-32000, -32000, 237, 56), &one));
        assert!(!lost((779, 41, 1882, 1286), &one));
        // maximized: a few pixels over every edge
        assert!(!lost((-11, -11, 3462, 1390), &one));
        // pushed aside by hand, a strip still shows; touching the edge from outside doesn't count
        assert!(!lost((3400, 1300, 1882, 1286), &one));
        assert!(lost((3440, 0, 1882, 1286), &one));
        assert!(lost((0, -1286, 1882, 1286), &one));
        // on a second screen to the left, and after that one is gone
        let two = [(0, 0, 3440, 1440), (-1920, 200, 1920, 1080)];
        assert!(!lost((-1800, 300, 1200, 800), &two));
        assert!(lost((-1800, 300, 1200, 800), &one));
        // no screen at all: nowhere to put it
        assert!(!lost((-32000, -32000, 237, 56), &[]));
        // far out numbers don't overflow
        assert!(lost((i32::MAX, i32::MAX, u32::MAX, u32::MAX), &one));
        // in the middle of the work area, also of one that is too small
        assert_eq!(super::centred((1882, 1286), (0, 0, 3440, 1368)), (779, 41));
        assert_eq!(super::centred((1882, 1286), (-1280, 100, 1200, 700)), (-1280, 100));
    }

    #[test]
    fn code_forms() {
        assert_eq!(super::parse_code("0x800f081f"), Some(0x800F081F));
        assert_eq!(super::parse_code("800F081F"), Some(0x800F081F));
        assert_eq!(super::parse_code("80070002"), Some(0x80070002));
        assert_eq!(super::parse_code("-2146498529"), Some(0x800F081F));
        assert_eq!(super::parse_code("2148468767"), Some(0x800F081F));
        assert_eq!(super::parse_code("hello"), None);
    }

    #[test]
    fn pwsh_module_folders_dropped() {
        let pf = [r"C:\Program Files".to_string(), r"C:\Program Files (x86)".to_string()];
        let docs = r"C:\Users\a\OneDrive\Documents";
        let pwsh = r"C:\Users\a\OneDrive\Documents\PowerShell\Modules;C:\Program Files\PowerShell\Modules;c:\program files\windowsapps\microsoft.powershell_7.7.1.0_x64__8wekyb3d8bbwe\Modules;C:\Program Files\PowerShell\7\Modules;C:\Program Files\WindowsPowerShell\Modules;C:\WINDOWS\system32\WindowsPowerShell\v1.0\Modules";
        assert_eq!(
            super::windows_powershell_module_path(pwsh, &pf, docs).as_deref(),
            Some(r"C:\Program Files\WindowsPowerShell\Modules;C:\WINDOWS\system32\WindowsPowerShell\v1.0\Modules")
        );
        // Windows PowerShell's own value, another program's module folder, and a folder that is only
        // named PowerShell stay as they are
        let other = r"C:\Program Files\WindowsPowerShell\Modules;C:\WINDOWS\system32\WindowsPowerShell\v1.0\Modules;C:\Tools\PSModules;D:\Work\PowerShell\Modules";
        assert_eq!(super::windows_powershell_module_path(other, &pf, docs), None);
        assert_eq!(super::windows_powershell_module_path(r"C:\Program Files\PowerShell\7\Modules", &pf, docs).as_deref(), Some(""));
    }

    #[test]
    fn dotnet_overrides_dropped() {
        let names = ["PATH", "COR_ENABLE_PROFILING", "Cor_Profiler_Path", "CORECLR_PROFILER", "COMPlus_Version", "DOTNET_STARTUP_HOOKS", "CORSAIR_DIR", "DOTNET"].map(std::ffi::OsString::from);
        let got = super::dotnet_overrides(names.into_iter());
        assert_eq!(got, ["COR_ENABLE_PROFILING", "Cor_Profiler_Path", "CORECLR_PROFILER", "COMPlus_Version", "DOTNET_STARTUP_HOOKS"].map(std::ffi::OsString::from));
    }

    #[test]
    fn webview_overrides_dropped() {
        let names = ["PATH", "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "webview2_browser_executable_folder", "WEBVIEW2_USER_DATA_FOLDER", "MY_WEBVIEW2_X", "WEBVIEW2"]
            .map(std::ffi::OsString::from);
        let got = super::webview_overrides(names.into_iter());
        assert_eq!(got, ["WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "webview2_browser_executable_folder", "WEBVIEW2_USER_DATA_FOLDER"].map(std::ffi::OsString::from));
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// What `fix_system_paths` sets on this PC, and that it changes nothing when the variables are
    /// right. Changes this test process's environment: run on its own.
    #[test]
    #[ignore]
    fn live_system_paths() {
        println!("first run changed {:?}", fix_system_paths());
        for n in ["SystemDrive", "SystemRoot", "windir", "ComSpec", "ProgramData", "ALLUSERSPROFILE", "ProgramFiles", "ProgramW6432", "ProgramFiles(x86)", "CommonProgramFiles", "CommonProgramW6432", "CommonProgramFiles(x86)"] {
            println!("{n} = {}", util::env(n));
        }
        // SAFETY: the test runs on its own (see above)
        unsafe { std::env::set_var("ProgramData", "C:\\Users\\Public\\fake") };
        assert_eq!(fix_system_paths(), ["ProgramData"]);
        assert!(fix_system_paths().is_empty());
    }

    /// A debug build started on its own console (the admin relaunch) frees it at start; starting
    /// child processes must still work afterwards. Opens and closes one console window.
    /// Writes the outcome to the file in RIGWISE_TEST_OUT (the test's own stdout is gone by then).
    #[test]
    #[ignore]
    fn live_spawn_after_console_drop() {
        use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
        let mut ids = [0u32; 4];
        let alone = unsafe { GetConsoleProcessList(&mut ids) };
        if std::env::var("RIGWISE_OLD_DROP").is_ok() {
            let _ = unsafe { FreeConsole() };
        } else {
            drop_own_console();
        }
        let gui = std::process::Command::new("rundll32.exe").env_remove("WEBVIEW2_USER_DATA_FOLDER").spawn().map(|mut c| c.wait().map(|s| s.code()));
        let con = std::process::Command::new("cmd.exe").args(["/c", "exit", "0"]).status().map(|s| s.success());
        let out = format!("processes on console at start: {alone}\nGUI child: {gui:?}\nconsole child: {con:?}\n");
        if let Ok(p) = std::env::var("RIGWISE_TEST_OUT") {
            let _ = std::fs::write(p, &out);
        }
        assert!(gui.is_ok() && con.is_ok(), "{out}");
    }

    /// Run from an elevated prompt: secured download folder, turbo limits, per-core multipliers and a
    /// fresh low-level diagnostics file (SPD with per-DIMM bus locking, Super I/O with CR07 restore).
    /// Reads only; the one write is the download folder's permissions, which the elevated app sets anyway.
    #[test]
    #[ignore]
    fn live_admin() {
        println!("admin={}", util::is_admin());
        assert!(util::is_admin(), "needs an elevated prompt");
        for d in [util::sub_dir("downloads")] {
            let parent = d.parent().unwrap().to_path_buf();
            for p in [parent, d] {
                let out = std::process::Command::new("icacls").arg(&p).output().unwrap();
                println!("ACL {}:\n{}", p.display(), String::from_utf8_lossy(&out.stdout).trim_end());
            }
        }
        let st = ring0::status();
        println!("ring0 state={} driver={} enabled={} msg={}", st.state, st.driver_version, st.enabled, st.message);
        match msr::power_info() {
            Ok(p) => println!("turbo={:?} e_turbo={:?} base={:?} pl1={:?} pl2={:?} tdp={:?}", p.turbo_ratios, p.e_turbo_ratios, p.base_ratio, p.pl1, p.pl2, p.tdp),
            Err(e) => println!("power_info: {e}"),
        }
        match msr::CpuMon::new() {
            Ok(mut m) => {
                let _ = m.sample();
                std::thread::sleep(std::time::Duration::from_millis(300));
                let n = m.sample();
                println!("bus={} MHz pkg={:?} °C power={:?} W", msr::bus_mhz(), n.package_temp, n.package_power);
                println!("ratios: {}", n.cores.iter().map(|c| format!("{}{}:x{}", c.kind, c.core, c.ratio)).collect::<Vec<_>>().join(" "));
            }
            Err(e) => println!("CpuMon: {e}"),
        }
        match ring0::save_diagnostics() {
            Ok(p) => println!("diag={}", p.display()),
            Err(e) => println!("diag error: {e}"),
        }
        ring0::clean_exit();
    }

    #[test]
    #[ignore]
    fn live_system() {
        let i = system::system_info().unwrap();
        println!("{}", serde_json::to_string_pretty(&i).unwrap());
    }

    #[test]
    #[ignore]
    fn live_apps() {
        let r = apps::scan(&settings::Settings::default());
        println!("installed={} updates={} err={}", r.installed.len(), r.updates.len(), r.winget_error);
        for a in &r.installed {
            if a.bits == 64 && a.x86 || a.bits == 32 && !a.x86 {
                println!("  bits {} but registry view {} | {} | {}", a.bits, if a.x86 { "32" } else { "64" }, a.name, a.dir);
            }
        }
        let unknown = r.installed.iter().filter(|a| a.bits == 0).count();
        println!("  bitness unknown for {unknown}");
        for u in &r.updates {
            println!("  {} | {} | {} -> {} | src={} scope={} pub={}", u.id, u.name, u.installed, u.available, u.source, u.scope, u.publisher);
        }
    }

    #[test]
    #[ignore]
    fn live_drivers() {
        let r = drivers::scan(&settings::Settings::default());
        println!("wu_drivers={} sys={} err={} problems={} board={}", r.wu_drivers.len(), r.system_updates.len(), r.wu_error, r.problem_devices.len(), r.board);
        for d in &r.wu_drivers { println!("  DRV [{}] {} | {} | {} | {} | {} | {} | older={} {} | absent={} | instead={} {}", d.category, d.title, d.maker, d.class, d.date, d.size_text, d.hwid, d.older, d.current, d.absent, d.instead, d.instead_date); }
        for s in &r.system_updates { println!("  SYS {} | {} | {} | opt={} big={} | {}", s.title, s.kb, s.size_text, s.optional, s.big, s.category); }
        for g in &r.gpus { println!("  GPU {} | {} | installed={} latest={} upd={} | {} | {}", g.name, g.vendor, g.installed, g.latest, g.update_available, g.note, g.download_url); }
        for p in &r.problem_devices { println!("  PROBLEM {} code={} {} {}", p.name, p.code, p.meaning, p.usb_place); }
        for g in &r.groups {
            println!("  GROUP {} ({} devices, {} updates)", g.name, g.devices.len(), g.updates);
            for d in &g.devices { println!("     - {} | {} | {} | {} | {}y inbox={}", d.name, d.provider, d.version, d.date, d.years, d.inbox); }
        }
        for v in &r.vendor_links { println!("  LINK {} | {} | {} | search={}", v.label, v.url, v.reason, v.search); }
        println!("GUIDES_JSON {}", serde_json::to_string(&r.guides).unwrap_or_default());
        for g in &r.guides {
            println!("  GUIDE [{}] {} | {} | {} | {}", g.level, g.key, g.title, g.kind, g.bus);
            println!("     devices: {}", g.devices.join(" / "));
            println!("     driver: {} generic={}", g.driver, g.generic);
            println!("     advice: {}", g.advice);
            println!("     pick: {} | compare: {} | search: {}", g.pick, g.compare, g.search);
            println!("     url: {} ({})", g.url, g.url_label);
        }
    }

    #[test]
    #[ignore]
    fn live_pending_restart() {
        println!("pending: {:?} / history: {:?}", crate::wu::pending_restart(), crate::wufix::pending_restart_titles());
    }

    #[test]
    #[ignore]
    fn live_wu() {
        let h = wufix::history();
        println!("history={} failing={} err={}", h.items.len(), h.failing.len(), h.error);
        for i in h.items.iter().take(15) { println!("  {} | {} | {} | {} {}", i.date, i.result, i.kb, i.title, i.code); }
        for f in &h.failing { println!("  FAILING {} {} x{} {} -> {:?}", f.kb, f.title, f.attempts, f.explain.code, f.explain.steps); }
        for c in wufix::health() { println!("  CHECK [{}] {} | {} | fix={}", c.level, c.title, c.detail, c.fix); }
    }

    #[test]
    #[ignore]
    fn live_disks() {
        let r = disk::scan(&Reporter::silent("disks"));
        println!("smartctl={} admin={} note={}", r.smartctl, r.admin, r.note);
        for d in &r.disks {
            println!("  #{} {} | {} {} | {} | {:?} | {} {} | life={:?} temp={:?} hours={:?} written={:?} src={}", d.index, d.model, d.bus, d.media, d.size_text, d.letters, d.health, d.health_text, d.life_left, d.temp, d.power_on_hours, d.written, d.source);
            for p in &d.problems { println!("     ! {p}"); }
            for n in &d.notes { println!("     - {n}"); }
            println!("     link={:?} {}", d.link.as_ref().map(|l| (&l.now, &l.max)), d.link_note);
        }
    }

    #[test]
    #[ignore]
    fn live_junk() {
        for j in cleanup::scan(&settings::Settings::default()) {
            println!("  {} | {} | {} files | on={} avail={} {}", j.name, j.size_text, j.files, j.default_on, j.available, j.note);
        }
    }

    #[test]
    #[ignore]
    fn live_registry() {
        let r = registry::scan(&settings::Settings::default());
        println!("issues={}", r.len());
        for i in &r {
            println!("  [{}] {} | {} | value={:?} | missing={}", i.category, i.detail, i.key, i.value, i.missing);
        }
    }
}
