//! Junk files: temp folders, update caches, leftover driver installers, old driver packages.

use serde::Serialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::drvstore;
use crate::progress::Reporter;
use crate::settings::Settings;
use crate::util::{self, fmt_size, log};

#[derive(Serialize, Clone, Debug)]
pub struct JunkItem {
    pub id: String,
    pub name: String,
    pub desc: String,
    pub size: u64,
    pub size_text: String,
    pub files: u64,
    pub default_on: bool,
    pub needs_admin: bool,
    pub available: bool,
    pub note: String,
    /// false when the folders could not be listed (no admin rights): `size` is then not the real size
    pub size_known: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct CleanResult {
    pub id: String,
    pub name: String,
    pub freed: u64,
    pub freed_text: String,
    pub deleted: u64,
    pub skipped: u64,
    pub message: String,
    /// False when the item was skipped or a step failed (`message` says why): the window shows it
    /// as a failure, never parses the message (0.8.18 review: a timed-out Delivery Optimization
    /// clean got the green "清理完成").
    pub ok: bool,
}

struct Target {
    id: &'static str,
    /// name and description are marked with `tk!` and translated with `i18n::t` where shown
    name: &'static str,
    desc: &'static str,
    paths: Vec<PathBuf>,
    use_age: bool,
    default_on: bool,
    needs_admin: bool,
    /// Why this target must not be cleaned on this PC (shown as the note), None = fine.
    blocked: Option<String>,
    /// fills `{browser}` in name and description ("" for the others)
    brand: &'static str,
}

impl Target {
    fn name(&self) -> String {
        crate::i18n::t(self.name).replace("{browser}", self.brand)
    }
    fn desc(&self) -> String {
        crate::i18n::t(self.desc).replace("{browser}", self.brand)
    }
}

/// How long an update's downloaded files must have been left alone before they count as leftovers.
/// Until 0.8.29 the whole folder was emptied, with Windows Update's services stopped first, whatever
/// Windows was doing with it: on the 9800X3D / X870E Taichi OCF (2026-12-23) it held 406 MB of KB5143899
/// while Windows' own updater was installing that update, ticked by default. Emptied then, the update
/// has to be downloaded again or fails.
const WU_SETTLED: Duration = Duration::from_secs(24 * 3600);

/// How long Razer's logs must not have been written to: the last days stay for Razer's support.
const RAZER_SETTLED: Duration = Duration::from_secs(7 * 24 * 3600);

/// Folders Razer's programs write their logs to and hardly ever empty, as (a folder Windows owns, the rest).
/// On the 7950X3D (2026-12-27) Synapse 4's own held 415 logs with 1.42 GB, 1.07 GB of it older than a week,
/// back to 2025, and those of the older Synapse 3 parts another 180 MB. Only the logs directly in them count
/// (`util::is_log`): no settings, macros, lighting profiles or game lists, which are in other folders, and
/// not `C:\Windows\Installer\Razer` (2.6 GB there), which Razer's repairs and uninstallers may need.
fn razer_logs(local: &str, pdata: &str, pf86: &str) -> Vec<(PathBuf, PathBuf)> {
    let mut v: Vec<(PathBuf, PathBuf)> = [
        (local, r"Razer\RazerAppEngine\User Data\Logs"),
        (pdata, r"Razer\RazerAppEngine\Logs"),
        (pdata, r"Razer\Razer Central\Logs"),
        (pdata, r"Razer\GameManager3\Logs"),
        (pdata, r"Razer\Services\Logs"),
        (pdata, r"Razer\Installer\Logs"),
        (pdata, r"Razer\Installer2\Logs"),
        (pf86, r"Razer Chroma SDK\logs"),
        (pf86, r"Razer\ChromaBroadcast\logs"),
        (pf86, r"Razer\Razer Services\GMS3\Log"),
    ]
    .into_iter()
    .map(|(b, r)| (PathBuf::from(b), PathBuf::from(r)))
    .collect();
    // Synapse 3's data, moved to a folder with the day's date when Synapse 4 was installed
    const OLD: &str = r"Razer\Razer Synapse3 Data";
    for e in std::fs::read_dir(Path::new(pdata).join(OLD)).into_iter().flatten().flatten() {
        v.push((PathBuf::from(pdata), Path::new(OLD).join(e.file_name()).join(r"GameManager\Logs")));
    }
    v.retain(|(b, r)| b.is_absolute() && b.join(r).is_dir());
    v
}

fn razer_target(folders: &[(PathBuf, PathBuf)]) -> Option<Target> {
    (!folders.is_empty()).then(|| Target {
        id: "razer_logs",
        name: tk!("雷蛇旧日志"),
        desc: tk!("雷蛇 Synapse 和 Chroma 写下的日志，只清一个星期没动过的。设备设置、宏和灯光方案都不会动。找雷蛇客服查问题时可能要用到，所以默认不勾"),
        paths: folders.iter().map(|(b, r)| b.join(r)).collect(),
        use_age: false,
        default_on: false,
        needs_admin: false,
        blocked: None,
        brand: "",
    })
}

fn razer_folders() -> Vec<(PathBuf, PathBuf)> {
    razer_logs(&util::env("LOCALAPPDATA"), &util::env("ProgramData"), &util::env("ProgramFiles(x86)"))
}

/// Why Windows Update's downloads have to stay for now: an update is being installed or waits for a restart.
fn update_unfinished() -> Option<String> {
    if crate::system::update_reboot_pending() {
        return Some(tr!("有 Windows 更新要重启后才算装完：重启以后再清"));
    }
    crate::wu::installing().then(|| tr!("Windows 正在安装更新，还要用这些文件：等它装完再清"))
}

fn targets() -> Vec<Target> {
    let windir = util::windir();
    let sysdrive = util::system_drive();
    let local = util::env("LOCALAPPDATA");
    let pdata = util::env("ProgramData");
    // a strange TEMP setting (drive root, user profile, Desktop, ...) must never be emptied
    let (temp_paths, temp_blocked) = match util::user_temp_dir() {
        Ok(p) => (vec![p], None),
        Err(why) => (vec![], Some(why)),
    };
    let mut v = vec![
        Target {
            id: "user_temp",
            name: tk!("你的临时文件"),
            desc: tk!("%TEMP% 里程序留下的临时文件（只删超过设定时间没动过的）"),
            paths: temp_paths,
            use_age: true,
            default_on: true,
            needs_admin: false,
            blocked: temp_blocked,
            brand: "",
        },
        Target {
            id: "win_temp",
            name: tk!("系统临时文件"),
            desc: tk!("Windows\\Temp 里的临时文件"),
            paths: vec![PathBuf::from(format!("{windir}\\Temp"))],
            use_age: true,
            default_on: true,
            needs_admin: true,
            blocked: None,
            brand: "",
        },
        Target {
            id: "wu_cache",
            name: tk!("已下载的 Windows 更新安装包"),
            desc: tk!("更新装好后留下的安装包（SoftwareDistribution\\Download）；最近一天动过的先留着，Windows 可能还要用"),
            paths: vec![PathBuf::from(format!("{windir}\\SoftwareDistribution\\Download"))],
            use_age: false,
            default_on: true,
            needs_admin: true,
            blocked: util::is_admin().then(update_unfinished).flatten(),
            brand: "",
        },
        Target {
            id: "delivery_opt",
            name: tk!("传递优化缓存"),
            desc: tk!("Windows 更新用来和其他电脑分享的缓存"),
            paths: vec![PathBuf::from(format!(
                "{windir}\\ServiceProfiles\\NetworkService\\AppData\\Local\\Microsoft\\Windows\\DeliveryOptimization\\Cache"
            ))],
            use_age: false,
            default_on: true,
            needs_admin: true,
            blocked: None,
            brand: "",
        },
        Target {
            id: "gpu_leftovers",
            name: tk!("显卡驱动安装残留"),
            desc: tk!("NVIDIA / AMD 驱动安装时解压出来、装完就没用的文件"),
            paths: vec![
                PathBuf::from(format!("{sysdrive}\\NVIDIA")),
                PathBuf::from(format!("{sysdrive}\\AMD")),
                PathBuf::from(format!("{pdata}\\NVIDIA Corporation\\Downloader")),
            ],
            use_age: false,
            default_on: true,
            needs_admin: false,
            blocked: None,
            brand: "",
        },
        Target {
            id: "error_reports",
            name: tk!("Windows 错误报告"),
            desc: tk!("程序崩溃后生成的报告文件"),
            paths: vec![
                PathBuf::from(format!("{pdata}\\Microsoft\\Windows\\WER\\ReportArchive")),
                PathBuf::from(format!("{pdata}\\Microsoft\\Windows\\WER\\ReportQueue")),
                PathBuf::from(format!("{local}\\Microsoft\\Windows\\WER\\ReportArchive")),
                PathBuf::from(format!("{local}\\Microsoft\\Windows\\WER\\ReportQueue")),
            ],
            use_age: false,
            default_on: true,
            needs_admin: false,
            blocked: None,
            brand: "",
        },
        Target {
            id: "thumbnails",
            name: tk!("缩略图缓存"),
            desc: tk!("资源管理器的图片缩略图缓存，删了会自动重新生成（正在用的会跳过）"),
            paths: vec![PathBuf::from(format!("{local}\\Microsoft\\Windows\\Explorer"))],
            use_age: false,
            default_on: false,
            needs_admin: false,
            blocked: None,
            brand: "",
        },
        Target {
            id: "crash_dumps",
            name: tk!("崩溃转储文件"),
            desc: tk!("程序或系统崩溃时的内存转储。排查蓝屏时有用，所以默认不勾"),
            paths: vec![
                PathBuf::from(format!("{local}\\CrashDumps")),
                PathBuf::from(format!("{windir}\\Minidump")),
                // kernel reports Windows writes when a driver hangs or resets (graphics driver
                // timeouts write WATCHDOG dumps, often several GB)
                PathBuf::from(format!("{windir}\\LiveKernelReports")),
            ],
            use_age: false,
            default_on: false,
            needs_admin: true,
            blocked: None,
            brand: "",
        },
        Target {
            id: "ku_downloads",
            name: tk!("机灵的下载残留"),
            desc: tk!("本程序下载后没删掉的安装包（比如安装中途失败的）"),
            // %LOCALAPPDATA% (normal rights) and %ProgramData% (elevated app)
            paths: util::download_dirs(),
            use_age: false,
            default_on: true,
            needs_admin: false,
            blocked: None,
            brand: "",
        },
    ];
    v.extend(razer_target(&razer_folders()));
    v.extend(browser_targets(&local, &util::env("APPDATA"), &crate::procs::exe_names()));
    for t in &mut v {
        let own = t.id == "ku_downloads";
        leave_out_links(t, |p| util::is_link(p) || (own && util::behind_link(p)));
    }
    v
}

/// A folder moved to another drive with a junction in its place (a %TEMP% on D:) is never emptied
/// (`util::clear_dir`). So it isn't counted as junk either, and a target with nothing else says why,
/// instead of offering the same gigabytes after every "freed 0".
fn leave_out_links(t: &mut Target, link: impl Fn(&Path) -> bool) {
    let (linked, rest): (Vec<PathBuf>, Vec<PathBuf>) = std::mem::take(&mut t.paths).into_iter().partition(|p| link(p));
    t.paths = rest;
    if t.blocked.is_none() && !linked.is_empty() && !t.paths.iter().any(|p| p.exists()) {
        t.blocked = Some(tr!("{path} 只是一个指向别处的链接（文件夹被挪到了别的位置）。为了不删错地方，机灵不清理链接指向的文件夹，要清的话请自己打开它清空", path = linked[0].display().to_string()));
    }
}

/// The web caches of the browsers in this user's profile, one target per browser. Only caches:
/// cookies (sign-ins), history, bookmarks, passwords and site data stay, unlike cleaners that sign
/// people out of every site. A browser that is running keeps its cache files open and may be
/// writing them, so its cache is left alone until it is closed (checked again when cleaning).
/// Never ticked by default and so never counted in the junk badge or the overview's total (the
/// maintainer, a heavy browser user, asked for that on 2026-12-17: an empty cache makes every site
/// slow once). Chrome held 1.11 GB of cache on the 13900KS that day.
fn browser_targets(local: &str, roaming: &str, running: &[String]) -> Vec<Target> {
    // Chromium browsers: every profile folder (it has a Preferences file) keeps these caches, and
    // the User Data folder the shader caches shared by all profiles
    const PROFILE: &[&str] = &["Cache", "Code Cache", "GPUCache", "DawnWebGPUCache", "DawnGraphiteCache"];
    const SHARED: &[&str] = &["ShaderCache", "GrShaderCache", "GraphiteDawnCache"];
    let chromium = |user_data: PathBuf| -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = SHARED.iter().map(|d| user_data.join(d)).collect();
        if let Ok(rd) = std::fs::read_dir(&user_data) {
            for e in rd.flatten() {
                let dir = e.path();
                if e.file_type().is_ok_and(|t| t.is_dir()) && dir.join("Preferences").is_file() {
                    out.extend(PROFILE.iter().map(|d| dir.join(d)));
                }
            }
        }
        out
    };
    let firefox = || -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(format!("{local}\\Mozilla\\Firefox\\Profiles")) else { return vec![] };
        rd.flatten().map(|e| e.path().join("cache2")).collect()
    };
    let opera = || -> Vec<PathBuf> {
        let mut out = Vec::new();
        for p in ["Opera Stable", "Opera GX Stable"] {
            out.push(PathBuf::from(format!("{local}\\Opera Software\\{p}\\Cache")));
            for d in ["Code Cache", "GPUCache"] {
                out.push(PathBuf::from(format!("{roaming}\\Opera Software\\{p}\\{d}")));
            }
        }
        out
    };
    let list: [(&'static str, &'static str, &'static str, Vec<PathBuf>); 6] = [
        ("browser_chrome", "Chrome", "chrome", chromium(PathBuf::from(format!("{local}\\Google\\Chrome\\User Data")))),
        ("browser_edge", "Edge", "msedge", chromium(PathBuf::from(format!("{local}\\Microsoft\\Edge\\User Data")))),
        ("browser_brave", "Brave", "brave", chromium(PathBuf::from(format!("{local}\\BraveSoftware\\Brave-Browser\\User Data")))),
        ("browser_vivaldi", "Vivaldi", "vivaldi", chromium(PathBuf::from(format!("{local}\\Vivaldi\\User Data")))),
        ("browser_opera", "Opera", "opera", opera()),
        ("browser_firefox", "Firefox", "firefox", firefox()),
    ];
    list.into_iter()
        .filter_map(|(id, brand, exe, paths)| {
            let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_dir()).collect();
            if paths.is_empty() {
                return None;
            }
            let blocked = running.iter().any(|n| n == exe).then(|| tr!("{browser} 正在运行：关掉它以后才能清它的缓存（有的浏览器关了窗口还会在后台运行，看看右下角托盘）", browser = brand));
            Some(Target {
                id,
                name: tk!("{browser} 网页缓存"),
                desc: tk!("{browser} 存下来的网页图片、脚本等缓存。删了以后每个网站第一次打开会慢一些，所以默认不勾；登录状态、浏览记录、书签和密码都不会动"),
                paths,
                use_age: false,
                default_on: false,
                needs_admin: false,
                blocked,
                brand,
            })
        })
        .collect()
}

fn is_thumb(name: &str) -> bool {
    let n = name.to_lowercase();
    (n.starts_with("thumbcache_") || n.starts_with("iconcache_")) && n.ends_with(".db")
}

fn measure(t: &Target, min_age: Duration) -> (u64, u64) {
    let mut total = (0u64, 0u64);
    for p in &t.paths {
        if !p.exists() {
            continue;
        }
        let (s, n) = if t.id == "thumbnails" {
            let mut s = (0u64, 0u64);
            if let Ok(rd) = std::fs::read_dir(p) {
                for e in rd.flatten() {
                    if is_thumb(&e.file_name().to_string_lossy()) {
                        if let Ok(m) = e.metadata() {
                            s.0 += m.len();
                            s.1 += 1;
                        }
                    }
                }
            }
            s
        } else if t.id == "delivery_opt" {
            let kept = do_kept();
            do_files(p).iter().filter(|f| !kept.contains(&do_key(f))).fold((0, 0), |a, f| (a.0 + f.2, a.1 + 1))
        } else if t.use_age {
            util::dir_size_older(p, min_age)
        } else if t.id == "wu_cache" {
            util::dir_size_older(p, WU_SETTLED)
        } else if t.id == "razer_logs" {
            util::logs_size(p, RAZER_SETTLED)
        } else {
            // files a running program holds open are skipped by the clean, so they don't count
            util::dir_size_older(p, Duration::ZERO)
        };
        total.0 += s;
        total.1 += n;
    }
    if t.id == "crash_dumps" {
        let m = PathBuf::from(format!("{}\\MEMORY.DMP", util::windir()));
        if let Ok(md) = std::fs::metadata(&m) {
            total.0 += md.len();
            total.1 += 1;
        }
    }
    total
}

/// Delivery Optimization keeps its downloads as sparse files: a paused 900 MB download is a 900 MB
/// file with 40 MB in it (seen 2026-12-16 on the 5980HX laptop: 4.39 GB of files, 1.40 GB on disk).
/// So its size is what the files take on disk. Windows refuses to delete downloads that are still
/// in progress or paused (`Delete-DeliveryOptimizationCache` keeps them, also finished parts of an
/// unfinished update), and that rest would read as junk after every clean: the files left after the
/// last clean are remembered in `do-kept.txt` with their size on disk and not counted again. Windows
/// may also empty a file and keep it at its full size: a download that later goes on writes into it,
/// so a file counts again once its size on disk changes. (path, size, size on disk) of every file
/// under `dir`.
fn do_files(dir: &Path) -> Vec<(PathBuf, u64, u64)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(e.path());
            } else if let Ok(m) = e.metadata() {
                let p = e.path();
                let disk = crate::space::on_disk(&p.to_string_lossy()).unwrap_or(m.len()).min(m.len());
                out.push((p, m.len(), disk));
            }
        }
    }
    out
}

fn do_key(f: &(PathBuf, u64, u64)) -> String {
    format!("{}\t{}", f.2, f.0.to_string_lossy().to_lowercase())
}

/// What the junk page's size leaves out: the files Windows refused to delete last time. It may be
/// done with them by now, and then the clean frees more than the page said (9800X3D + 4080 SUPER,
/// 2026-12-23: 610 MB shown, 2.87 GB freed).
fn kept_note(t: &Target) -> String {
    let kept = do_kept();
    let size: u64 = t.paths.iter().flat_map(|p| do_files(p)).filter(|f| kept.contains(&do_key(f))).map(|f| f.2).sum();
    if size < 1 << 20 {
        return String::new();
    }
    tr!("另有 {size} 上次 Windows 还在用，没让删，没算在这个大小里；清理时会再试一次", size = fmt_size(size))
}

fn do_kept_file() -> PathBuf {
    util::data_dir().join("do-kept.txt")
}

/// The Delivery Optimization files Windows kept at the last clean (see `do_files`).
fn do_kept() -> HashSet<String> {
    std::fs::read_to_string(do_kept_file()).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
}

fn save_do_kept(left: &[(PathBuf, u64, u64)]) {
    let txt: String = left.iter().map(|f| do_key(f) + "\n").collect();
    let _ = if txt.is_empty() { std::fs::remove_file(do_kept_file()) } else { util::write_atomic(&do_kept_file(), txt) };
}

/// Can every existing folder of this target be listed? Without admin rights Windows\Temp, the
/// delivery-optimization cache and the minidump folder refuse, and their size would read as 0,
/// which looks like "nothing to clean" (seen 2026-12-12: 9.73 GB as a normal user, 20.28 GB elevated).
fn readable(t: &Target) -> bool {
    // not `exists()`: that is false when access is denied (the NetworkService profile), so only a
    // real "not found" counts as nothing there
    let found_or_gone = |r: std::io::Result<()>| r.map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |_| true);
    let dump_ok = t.id != "crash_dumps" || found_or_gone(std::fs::metadata(format!("{}\\MEMORY.DMP", util::windir())).map(|_| ()));
    dump_ok && t.paths.iter().all(|p| found_or_gone(std::fs::read_dir(p).map(|_| ())))
}

fn recycle_bin_size() -> (u64, u64) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    unsafe {
        if SHQueryRecycleBinW(PCWSTR::null(), &mut info).is_ok() {
            return (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64);
        }
    }
    (0, 0)
}

/// The deleted files and folders in one user's Recycle Bin folder ("$R…") that still have their
/// record ("$I…" with the same rest of the name).
fn recycled_in(dir: &Path) -> Vec<PathBuf> {
    let names: HashSet<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.iter().filter(|n| n.strip_prefix("$R").is_some_and(|rest| names.contains(&format!("$I{rest}")))).map(|n| dir.join(n)).collect()
}

/// The same for the signed-in user on every fixed drive.
fn recycled_items() -> Vec<PathBuf> {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    let sid = crate::startup::current_sid();
    if sid.is_empty() {
        return vec![];
    }
    let mask = unsafe { GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter(|(i, _)| mask & (1 << i) != 0)
        .map(|(_, c)| format!("{c}:\\"))
        .filter(|root| unsafe { GetDriveTypeW(&windows::core::HSTRING::from(root.as_str())) } == 3) // DRIVE_FIXED
        .flat_map(|root| recycled_in(&Path::new(&root).join("$Recycle.Bin").join(&sid)))
        .collect()
}

/// How much of `items` is still on the disk: (bytes, number of items).
fn still_there(items: &[PathBuf]) -> (u64, u64) {
    let (mut size, mut n) = (0, 0);
    for p in items {
        if let Ok(m) = std::fs::symlink_metadata(p) {
            size += if m.is_dir() { util::dir_size(p).0 } else { m.len() };
            n += 1;
        }
    }
    (size, n)
}

pub fn scan(s: &Settings) -> Vec<JunkItem> {
    let admin = util::is_admin();
    let min_age = Duration::from_secs(s.temp_min_age_hours as u64 * 3600);
    let mut out = Vec::new();
    for t in targets() {
        let (size, files) = measure(&t, min_age);
        let available = t.blocked.is_none() && (!t.needs_admin || admin);
        let known = admin || !t.needs_admin || readable(&t);
        out.push(JunkItem {
            id: t.id.into(),
            name: t.name(),
            desc: t.desc(),
            size,
            size_text: if known { fmt_size(size) } else { "—".into() },
            files,
            default_on: t.default_on,
            needs_admin: t.needs_admin,
            available,
            note: match &t.blocked {
                Some(why) => why.clone(),
                None if !known => tr!("需要管理员权限（现在统计不到大小）"),
                None if !available => tr!("需要管理员权限"),
                None if t.id == "delivery_opt" => kept_note(&t),
                None => String::new(),
            },
            size_known: known,
        });
    }
    let (rb, rn) = recycle_bin_size();
    out.push(JunkItem {
        id: "recycle_bin".into(),
        name: tr!("回收站"),
        desc: tr!("清空回收站里的文件（清空后找不回来，所以默认不勾）"),
        size: rb,
        size_text: fmt_size(rb),
        files: rn,
        default_on: false,
        needs_admin: false,
        available: true,
        note: String::new(),
        size_known: true,
    });
    let (od_size, od_n, od_note, od_known) = match drvstore::old() {
        Ok(v) => (v.iter().map(|d| d.size).sum::<u64>(), v.len() as u64, if admin { String::new() } else { tr!("需要管理员权限") }, true),
        Err(e) => (0, 0, e, false),
    };
    out.push(JunkItem {
        id: "old_drivers".into(),
        name: tr!("旧版本驱动包"),
        desc: tr!("驱动仓库里已经被新版本替代、没有设备在用的旧驱动。每种驱动会留下上一个版本，新驱动出问题时还能“回退驱动”。旧显卡驱动不留，每个可能上 GB，要换回去得重新下载"),
        size: od_size,
        size_text: if od_known { fmt_size(od_size) } else { "—".into() },
        files: od_n,
        default_on: false,
        needs_admin: true,
        available: admin,
        note: od_note,
        size_known: od_known,
    });
    let unknown = out.iter().filter(|x| !x.size_known).count();
    let size = fmt_size(out.iter().map(|x| x.size).sum());
    log(&if unknown > 0 {
        tr!("垃圾扫描：共 {size}（另有 {n} 项需要管理员权限才能统计）", size, n = unknown)
    } else {
        tr!("垃圾扫描：共 {size}", size)
    });
    out
}

/// Stop the services that are running among `names`; returns those (to start them again after).
fn stop_services(names: &[&str]) -> Vec<String> {
    let list = names.join(",");
    let o = util::powershell(
        "foreach ($n in $env:KU_ARG0.Split(',')) { $s = Get-Service -Name $n -ErrorAction SilentlyContinue; if ($s -and $s.Status -ne 'Stopped') { Stop-Service -Name $n -Force -ErrorAction SilentlyContinue; $n } }",
        &[&list],
        Duration::from_secs(120),
    );
    let ran: Vec<String> = o.map(|o| o.stdout.lines().map(|l| l.trim().to_string()).filter(|l| names.contains(&l.as_str())).collect()).unwrap_or_default();
    ran
}

fn start_services(names: &[String]) {
    if names.is_empty() {
        return;
    }
    let list = names.join(",");
    let _ = util::powershell(
        "foreach ($n in $env:KU_ARG0.Split(',')) { Start-Service -Name $n -ErrorAction SilentlyContinue }",
        &[&list],
        Duration::from_secs(120),
    );
}

/// Delivery Optimization's cache goes before Windows Update's downloads: that clean stops and
/// restarts dosvc, and `Delete-DeliveryOptimizationCache` run right after the restart deleted
/// nothing (9800X3D, 2026-12-21: 20 cached jobs, 3.82 GB, none pinned; 1 s, 0 freed, all of it
/// then called "still in use by Windows"; the same command a minute later deleted all 20).
fn clean_order(ids: &[String]) -> Vec<String> {
    let mut v = ids.to_vec();
    if let (Some(d), Some(w)) = (v.iter().position(|x| x == "delivery_opt"), v.iter().position(|x| x == "wu_cache")) {
        if d > w {
            let x = v.remove(d);
            v.insert(w, x);
        }
    }
    v
}

pub fn clean(ids: &[String], s: &Settings, rep: &Reporter) -> Vec<CleanResult> {
    let admin = util::is_admin();
    let min_age = Duration::from_secs(s.temp_min_age_hours as u64 * 3600);
    let mut results = Vec::new();
    let all = targets();
    for id in &clean_order(ids) {
        let mut r = CleanResult { id: id.clone(), name: id.clone(), freed: 0, freed_text: String::new(), deleted: 0, skipped: 0, message: String::new(), ok: false };
        let mut step_failed = false;
        rep.send(id, "clean", &tr!("正在清理…"));
        if let Some(t) = all.iter().find(|t| t.id == id) {
            r.name = t.name();
            if let Some(why) = &t.blocked {
                r.message = tr!("已跳过：{why}", why);
                r.freed_text = fmt_size(0);
                log(&tr!("清理 {name}：{msg}", name = r.name, msg = r.message));
                rep.send(id, "error", &r.message);
                results.push(r);
                continue;
            }
            if t.needs_admin && !admin {
                r.message = tr!("需要管理员权限，已跳过");
                r.freed_text = fmt_size(0);
                log(&tr!("清理 {name}：{msg}", name = r.name, msg = r.message));
                rep.send(id, "error", &r.message);
                results.push(r);
                continue;
            }
            if t.id == "delivery_opt" {
                let on_disk = |v: &[(PathBuf, u64, u64)]| v.iter().map(|f| f.2).sum::<u64>();
                let before = on_disk(&t.paths.iter().flat_map(|p| do_files(p)).collect::<Vec<_>>());
                let ran = util::powershell("Delete-DeliveryOptimizationCache -Force -ErrorAction Stop", &[], Duration::from_secs(300));
                // the cmdlet's own failure (Delivery Optimization's service disabled, PowerShell
                // blocked, a time-out): what is left isn't "kept by Windows", so it stays junk
                let failed = match &ran {
                    Err(e) => Some(e.clone()),
                    Ok(o) if o.timed_out => Some(tr!("五分钟内没有完成")),
                    Ok(o) if !o.ok() => Some(o.stderr.trim().lines().next().unwrap_or("").to_string()),
                    Ok(_) => None,
                };
                let left: Vec<_> = t.paths.iter().flat_map(|p| do_files(p)).collect();
                let after = on_disk(&left);
                r.freed = before.saturating_sub(after);
                if let Some(e) = failed {
                    log(&format!("Delete-DeliveryOptimizationCache failed: {e}"));
                    r.message = tr!("Windows 的传递优化清理命令没能完成：{e}。剩下的文件下次扫描还会显示", e);
                    step_failed = true;
                } else {
                    save_do_kept(&left);
                }
                if after > 0 && r.message.is_empty() {
                    // Windows keeps downloads that are still in progress or paused (Windows Update,
                    // Microsoft Store) and files pinned for sharing.
                    r.message = tr!("释放了 {freed}。剩下的 {size} 是 Windows 还在用的文件（例如 Windows 更新或微软商店暂停中、还没下完的下载），Windows 不让删，删了也会重新下载", freed = fmt_size(r.freed), size = fmt_size(after));
                }
            } else {
                // Windows Update's services hold some of its downloads open, but they are stopped only
                // when nothing in there changed lately: never in the middle of a download or an install.
                // Only the services that ran are started again afterwards.
                let wu = t.id == "wu_cache";
                let quiet = wu && !t.paths.iter().any(|p| p.exists() && util::changed_within(p, WU_SETTLED));
                let stopped = if quiet { stop_services(&["wuauserv", "bits", "dosvc"]) } else { Vec::new() };
                let age = if wu { WU_SETTLED } else if t.use_age { min_age } else { Duration::ZERO };
                for p in &t.paths {
                    if !p.exists() {
                        continue;
                    }
                    if t.id == "thumbnails" {
                        if let Ok(rd) = std::fs::read_dir(p) {
                            for e in rd.flatten() {
                                if is_thumb(&e.file_name().to_string_lossy()) {
                                    let len = e.metadata().map(|m| m.len()).unwrap_or(0);
                                    if std::fs::remove_file(e.path()).is_ok() {
                                        r.freed += len;
                                        r.deleted += 1;
                                    } else {
                                        r.skipped += 1;
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if t.id == "razer_logs" {
                        // every folder on the way is checked: %LOCALAPPDATA%'s and %ProgramData%'s belong to normal-rights programs
                        if let Some((base, rel)) = razer_folders().into_iter().find(|(b, r)| b.join(r) == *p) {
                            let (f, d, k) = util::clear_logs_under(&base, &rel, RAZER_SETTLED);
                            r.freed += f;
                            r.deleted += d;
                            r.skipped += k;
                        }
                        continue;
                    }
                    // our own downloads: every folder below %LOCALAPPDATA% is checked, not only the last
                    let own = (t.id == "ku_downloads").then(util::download_roots).and_then(|v| v.into_iter().find(|(b, r)| b.join(r) == *p));
                    let (f, d, k) = match own {
                        Some((base, rel)) => util::clear_dir_under(&base, &rel),
                        None => util::clear_dir(p, age),
                    };
                    r.freed += f;
                    r.deleted += d;
                    r.skipped += k;
                }
                if t.id == "crash_dumps" {
                    let m = PathBuf::from(format!("{}\\MEMORY.DMP", util::windir()));
                    if let Ok(md) = std::fs::metadata(&m) {
                        if std::fs::remove_file(&m).is_ok() {
                            r.freed += md.len();
                            r.deleted += 1;
                        }
                    }
                }
                start_services(&stopped);
            }
        } else if id == "recycle_bin" {
            use windows::core::PCWSTR;
            use windows::Win32::UI::Shell::{SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND};
            r.name = tr!("回收站");
            let (size, n) = recycle_bin_size();
            let items = recycled_items();
            let ok = unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND).is_ok() };
            // A file in use stays on the disk, but Windows drops its record (after Cancel in its own
            // "File In Use" window) and counts the bin as empty from then on, so its count alone
            // reported that file's size as freed (13900KS, 2026-12-23).
            let (size_kept, kept) = still_there(&items);
            let (size_seen, seen) = if ok { (0, 0) } else { recycle_bin_size() };
            let (size_left, left) = (size_kept.max(size_seen), kept.max(seen));
            r.freed = size.saturating_sub(size_left);
            r.deleted = n.saturating_sub(left);
            if left > 0 {
                step_failed = true;
                r.message = tr!("回收站没清空：还剩 {n} 项（{size}），可能正被使用或没有权限删除", n = left, size = fmt_size(size_left));
            }
        } else if id == "old_drivers" {
            r.name = tr!("旧版本驱动包");
            match if admin { drvstore::old() } else { Err(tr!("需要管理员权限，已跳过")) } {
                Ok(list) => {
                    let mut refused = String::new();
                    for d in list {
                        rep.send(id, "clean", &tr!("正在删除旧驱动 {provider} {version}（{inf}）…", provider = d.provider, version = d.version, inf = d.inf));
                        // no /force: Windows refuses to remove a package that is still in use
                        match util::run("pnputil.exe", &["/delete-driver", &d.inf], Duration::from_secs(300)) {
                            // 3010: deleted, gone for good after a restart
                            Ok(o) if o.ok() || (o.code == Some(3010) && !o.timed_out) => {
                                r.freed += d.size;
                                r.deleted += 1;
                                log(&tr!("已删除旧驱动 {inf} {original} {provider} {version}", inf = d.inf, original = d.original, provider = d.provider, version = d.version));
                            }
                            o => {
                                r.skipped += 1;
                                let why = o.map_or_else(|e| e, |o| if o.timed_out { tr!("超时") } else { last_line(&o.stdout, &o.stderr) });
                                log(&format!("pnputil could not delete {} ({}): {why}", d.inf, d.original));
                                refused = why;
                            }
                        }
                    }
                    if r.skipped > 0 {
                        step_failed = r.deleted == 0;
                        r.message = if step_failed {
                            tr!("{n} 个旧驱动包都没删掉：{why}", n = r.skipped, why = refused)
                        } else {
                            tr!("释放了 {size}，另有 {n} 个旧驱动包没删掉：{why}", size = fmt_size(r.freed), n = r.skipped, why = refused)
                        };
                    }
                }
                Err(e) => {
                    r.message = e;
                    step_failed = true;
                }
            }
        }
        r.freed_text = fmt_size(r.freed);
        r.ok = !step_failed;
        if r.message.is_empty() {
            r.message = if r.skipped > 0 {
                tr!("释放了 {size}（{n} 个正在使用的文件已跳过）", size = r.freed_text, n = r.skipped)
            } else {
                tr!("释放了 {size}", size = r.freed_text)
            };
        }
        log(&tr!("清理 {name}：{msg}（删除 {deleted} 个，跳过 {skipped} 个）", name = r.name, msg = r.message, deleted = r.deleted, skipped = r.skipped));
        rep.send(id, if step_failed { "error" } else { "done" }, &r.message);
        results.push(r);
    }
    results
}

/// The last line a program wrote, where pnputil says why it refused.
pub(crate) fn last_line(stdout: &str, stderr: &str) -> String {
    let last = |s: &str| s.lines().map(str::trim).rfind(|l| !l.is_empty()).map(str::to_string);
    last(stdout).or_else(|| last(stderr)).unwrap_or_else(|| "pnputil".into())
}

#[cfg(test)]
mod tests {

    /// What is in the bin has its record beside it; what a clean couldn't delete still counts, also
    /// when Windows dropped the record.
    #[test]
    fn what_stays_in_the_bin_counts() {
        let d = std::env::temp_dir().join(format!("rwbin{}", std::process::id()));
        std::fs::create_dir_all(d.join("$RDIR")).unwrap();
        for (f, n) in [("$RAAA.txt", 10), ("$IAAA.txt", 1), ("$RDIR\\x.bin", 5), ("$IDIR", 1), ("$ROLD.txt", 100), ("desktop.ini", 3)] {
            std::fs::write(d.join(f), vec![0u8; n]).unwrap();
        }
        let mut items = super::recycled_in(&d);
        items.sort();
        assert_eq!(items, [d.join("$RAAA.txt"), d.join("$RDIR")]);
        assert_eq!(super::still_there(&items), (15, 2));
        for f in ["$RAAA.txt", "$IAAA.txt", "$IDIR"] {
            std::fs::remove_file(d.join(f)).unwrap();
        }
        assert_eq!(super::still_there(&items), (5, 1));
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(super::still_there(&items), (0, 0));
        assert!(super::recycled_in(&d).is_empty());
    }

    /// A moved %TEMP%: neither counted nor reported as cleaned.
    #[test]
    fn a_linked_folder_is_not_junk() {
        use std::path::{Path, PathBuf};
        let here = std::env::temp_dir();
        let target = |paths: Vec<PathBuf>| super::Target { id: "user_temp", name: "x", desc: "x", paths, use_age: true, default_on: true, needs_admin: false, blocked: None, brand: "" };
        let moved = PathBuf::from("C:\\moved");
        let link = |p: &Path| p == Path::new("C:\\moved");
        let mut t = target(vec![moved.clone()]);
        super::leave_out_links(&mut t, link);
        assert!(t.paths.is_empty() && t.blocked.as_ref().is_some_and(|w| w.contains("C:\\moved")));
        assert_eq!(super::measure(&t, std::time::Duration::ZERO), (0, 0));
        // the other folders of a target are still cleaned
        let mut t = target(vec![moved, here.clone()]);
        super::leave_out_links(&mut t, link);
        assert!(t.paths == [here.clone()] && t.blocked.is_none());
        let mut t = target(vec![here]);
        super::leave_out_links(&mut t, link);
        assert!(t.paths.len() == 1 && t.blocked.is_none());
    }

    /// An update's folder that Windows touched within the last day is neither counted nor emptied.
    #[test]
    fn update_downloads_in_use_stay() {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        let root = std::env::temp_dir().join(format!("rigwise-wu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86400);
        for f in [r"done\a.cab", r"done\inst\b.dll", r"now\a.cab", r"now\inst\b.dll"] {
            std::fs::create_dir_all(root.join(f).parent().unwrap()).unwrap();
            std::fs::write(root.join(f), [1u8; 10]).unwrap();
        }
        // everything is three days old, except one file of the second update
        for f in [r"done\a.cab", r"done\inst\b.dll", r"now\a.cab", r"done\inst", "done", r"now\inst", "now"] {
            let h = std::fs::OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(root.join(f)).unwrap();
            h.set_times(std::fs::FileTimes::new().set_created(old).set_modified(old)).unwrap();
        }
        let t = super::Target { id: "wu_cache", name: "x", desc: "x", paths: vec![root.clone()], use_age: false, default_on: true, needs_admin: true, blocked: None, brand: "" };
        assert_eq!(super::measure(&t, std::time::Duration::ZERO), (20, 2));
        assert!(super::util::changed_within(&root, super::WU_SETTLED));
        assert_eq!(super::util::clear_dir(&root, super::WU_SETTLED), (20, 2, 0));
        assert!(!root.join("done").exists() && root.join(r"now\a.cab").exists() && root.join(r"now\inst\b.dll").exists());
        assert_eq!(super::measure(&t, std::time::Duration::ZERO), (0, 0));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// What this PC's Windows Update folder holds and whether it may be emptied (read-only).
    #[test]
    #[ignore]
    fn live_update_cache() {
        let t0 = std::time::Instant::now();
        let why = super::update_unfinished();
        println!("unfinished: {why:?} ({} ms)", t0.elapsed().as_millis());
        let p = std::path::PathBuf::from(format!("{}\\SoftwareDistribution\\Download", super::util::windir()));
        println!("all {:?}, older than a day {:?}, changed lately {}", super::util::dir_size(&p), super::util::dir_size_older(&p, super::WU_SETTLED), super::util::changed_within(&p, super::WU_SETTLED));
    }

    /// Browser caches: only cache folders of real profiles, nothing for a browser that isn't there,
    /// and a running browser is left alone.
    #[test]
    fn browser_caches_only() {
        let root = std::env::temp_dir().join(format!("rigwise_browser_{}", std::process::id()));
        let local = root.join("Local");
        let roaming = root.join("Roaming");
        let ud = local.join("Google\\Chrome\\User Data");
        for d in ["Default\\Cache\\Cache_Data", "Default\\Code Cache", "Default\\Network", "Profile 1\\GPUCache", "Crashpad\\Cache", "GrShaderCache"] {
            std::fs::create_dir_all(ud.join(d)).unwrap();
        }
        std::fs::write(ud.join("Default\\Preferences"), "{}").unwrap();
        std::fs::write(ud.join("Profile 1\\Preferences"), "{}").unwrap();
        std::fs::create_dir_all(local.join("Mozilla\\Firefox\\Profiles\\ab12.default-release\\cache2")).unwrap();
        let (l, r) = (local.to_string_lossy().to_string(), roaming.to_string_lossy().to_string());
        let t = super::browser_targets(&l, &r, &[]);
        assert_eq!(t.iter().map(|t| t.id).collect::<Vec<_>>(), vec!["browser_chrome", "browser_firefox"]);
        let rel: Vec<String> = t[0].paths.iter().map(|p| p.strip_prefix(&ud).unwrap().to_string_lossy().to_string()).collect();
        let mut rel = rel;
        rel.sort();
        // cookies, history and the like (Network, the profile's own files) and other folders named Cache
        // outside a profile (Crashpad) are never listed
        assert_eq!(rel, vec!["Default\\Cache", "Default\\Code Cache", "GrShaderCache", "Profile 1\\GPUCache"]);
        // never ticked by default (so never in the badge), no admin rights needed
        assert!(t.iter().all(|t| t.blocked.is_none() && !t.default_on && !t.needs_admin));
        assert_eq!(t[0].name(), crate::i18n::t("{browser} 网页缓存").replace("{browser}", "Chrome"));
        // Chrome running: blocked, Firefox not
        let t = super::browser_targets(&l, &r, &["chrome".to_string(), "explorer".to_string()]);
        assert!(t[0].blocked.is_some() && t[1].blocked.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Razer's log folders and nothing else of Razer's; no item on a PC without them.
    #[test]
    fn razers_log_folders() {
        use std::path::Path;
        let root = std::env::temp_dir().join(format!("rwrazer{}", std::process::id()));
        let (l, p, x) = (root.join("local"), root.join("pdata"), root.join("pf86"));
        for d in [
            l.join(r"Razer\RazerAppEngine\User Data\Logs"),
            l.join(r"Razer\RazerAppEngine\User Data\Default\Service Worker"),
            p.join(r"Razer\Razer Central\Logs"),
            p.join(r"Razer\Razer Central\Accounts"),
            p.join(r"Razer\Razer Synapse3 Data\2025-02-12-11-24-57\GameManager\Logs"),
            p.join(r"Razer\Razer Synapse3 Data\2025-02-12-11-24-57\Devices"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        let s = |p: &Path| p.to_string_lossy().to_string();
        let found = super::razer_logs(&s(&l), &s(&p), &s(&x));
        let none = super::razer_logs(&s(&x), "", &s(&x));
        std::fs::remove_dir_all(&root).unwrap();
        let rel: Vec<String> = found.iter().map(|(b, r)| s(&b.join(r).strip_prefix(&root).unwrap())).collect();
        assert_eq!(rel, [r"local\Razer\RazerAppEngine\User Data\Logs", r"pdata\Razer\Razer Central\Logs", r"pdata\Razer\Razer Synapse3 Data\2025-02-12-11-24-57\GameManager\Logs"]);
        assert!(none.is_empty() && super::razer_target(&none).is_none());
        assert_eq!(super::razer_target(&found).map(|t| (t.id, t.paths.len(), t.default_on, t.needs_admin)), Some(("razer_logs", 3, false, false)));
    }

    /// The junk scan as the junk page gets it (read-only): cargo test --lib live_junk_scan -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_junk_scan() {
        for j in super::scan(&crate::settings::load()) {
            println!("{:<16} {:>10} {:>7} files  known {} available {}  {}  {}", j.id, j.size_text, j.files, j.size_known, j.available, j.name, j.note);
        }
    }
    use super::*;

    #[test]
    fn delivery_optimization_cleans_before_windows_update_restarts_it() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // the window's order on 2026-12-21
        assert_eq!(clean_order(&ids(&["user_temp", "wu_cache", "delivery_opt"])), ids(&["user_temp", "delivery_opt", "wu_cache"]));
        assert_eq!(clean_order(&ids(&["delivery_opt", "user_temp", "wu_cache"])), ids(&["delivery_opt", "user_temp", "wu_cache"]));
        assert_eq!(clean_order(&ids(&["wu_cache", "thumbnails"])), ids(&["wu_cache", "thumbnails"]));
        assert_eq!(clean_order(&ids(&["delivery_opt"])), ids(&["delivery_opt"]));
    }

    /// A preallocated download like Delivery Optimization's: the file is big, the disk use small.
    #[test]
    fn delivery_optimization_counts_space_on_disk() {
        let dir = std::env::temp_dir().join(format!("rigwise-do-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("job")).unwrap();
        std::fs::write(dir.join("job").join("content.phf"), vec![7u8; 4096]).unwrap();
        let bin = dir.join("job").join("content.bin");
        std::fs::File::create(&bin).unwrap();
        // fsutil marks the file sparse (works without admin on one's own file); then growing it
        // allocates nothing
        let sparse = std::process::Command::new("fsutil").args(["sparse", "setflag"]).arg(&bin).output().is_ok_and(|o| o.status.success());
        std::fs::OpenOptions::new().write(true).open(&bin).unwrap().set_len(64 << 20).unwrap();

        let mut files = do_files(&dir);
        files.sort();
        assert_eq!(files.len(), 2);
        assert_eq!((files[0].1, files[1].1), (64 << 20, 4096));
        assert_eq!(files[1].2, 4096, "a normal file counts its size");
        if sparse {
            assert!(files[0].2 < 1 << 20, "sparse file counted {} bytes", files[0].2);
        }
        // the "kept by Windows" list goes by size on disk: a kept file that fills up counts again
        assert_eq!(do_key(&files[0]), do_key(&(files[0].0.clone(), files[0].1 + 1, files[0].2)));
        assert_ne!(do_key(&files[0]), do_key(&(files[0].0.clone(), files[0].1, files[0].2 + 4096)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
