//! 救援模式: RigWise on a PC that doesn't start Windows any more. Opened from the command prompt of Windows'
//! recovery environment, or of a Windows Setup stick, it shows a window of its own (rescue_ui.rs), because there is
//! no WebView2 there. The maintainer's wish, 2026-12-31.
//!
//! - It only reads the PC: nothing is repaired, no registry file is loaded, the event log is read from a copy.
//!   What helps is said in words, and the user does it.
//! - What it writes goes onto the stick (the report), or to the drive the user picks (copied files).
//! - The recovery environment is a small Windows running from memory: no PowerShell, no `pdh.dll`, no `msi.dll`,
//!   which RigWise.exe therefore loads only when they are needed (build.rs), and no driver for the folders OneDrive
//!   looks after. So nothing here may call a module that needs one of those, and files are copied out of NTFS' own
//!   file table (`undelete::living`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::disk::Disk;
use crate::regf::{Hive, Key};
use crate::undelete::{self, u32_at, u64_at, utf16, Drive, Lost};
use crate::util::{self, fmt_size, log};

pub const ARG: &str = "--rescue";

/// Windows' recovery environment or Setup: both are a Windows PE, which says so here.
pub fn in_recovery() -> bool {
    use std::sync::OnceLock;
    static PE: OnceLock<bool> = OnceLock::new();
    *PE.get_or_init(|| winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Control\MiniNT").is_ok())
}

pub fn wanted() -> bool {
    in_recovery() || std::env::args().skip(1).any(|a| a == ARG)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd, Eq, Ord)]
pub enum Weight {
    /// Windows can't start, or files are in danger
    Bad,
    Warn,
    #[default]
    Note,
}

/// Something found, in words, with what helps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Finding {
    pub id: &'static str,
    pub weight: Weight,
    pub title: String,
    pub detail: String,
    pub steps: Vec<String>,
}

fn finding(id: &'static str, weight: Weight, title: String, detail: String, steps: &[String]) -> Finding {
    Finding { id, weight, title, detail, steps: steps.to_vec() }
}

/// Minutes behind UTC, of the Windows on the disk: the recovery environment has a time zone of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Zone(Option<i32>);

impl Zone {
    fn text(&self, utc: i64) -> String {
        let at = |t: i64| chrono::DateTime::from_timestamp(t, 0).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default();
        match self.0 {
            Some(bias) => at(utc - bias as i64 * 60),
            None => format!("{} UTC", at(utc)),
        }
    }
}

/// A Windows on one of the disks.
#[derive(Clone, Debug, Default)]
pub struct Installed {
    /// its volume, `\\?\Volume{…}\`
    pub volume: String,
    /// where it is here: "D:", which may be another letter than in Windows itself
    pub letter: String,
    root: PathBuf,
    name: String,
    pub computer: String,
    zone: Zone,
    /// the last changes to its registry are still in the log files, which aren't read
    behind: bool,
    /// it was used last: the newest write to its registry
    last: Option<i64>,
    // None: couldn't be read
    crashes: Option<Vec<Crash>>,
    updates: Option<Vec<(i64, String)>>,
    drivers: Option<Vec<(i64, String)>>,
    repair: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Crash {
    when: i64,
    code: u64,
    params: [u64; 4],
    /// the driver the address belongs to that the stop code names
    module: String,
    /// that driver is Windows' own file
    windows_own: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub findings: Vec<Finding>,
    pub disks: Vec<Disk>,
    pub drives: Vec<Drive>,
    pub windows: Vec<Installed>,
    /// what couldn't be read, by name
    pub unread: Vec<String>,
    pub admin: bool,
}

// ------------------------------------------------------------------ the whole check

/// Looks at everything. `step` gets what is being looked at.
pub fn look(step: &mut dyn FnMut(String)) -> Seen {
    let mut s = Seen { admin: util::is_admin(), ..Default::default() };
    step(tr!("正在检查硬盘…"));
    s.disks = crate::imaging::disks().iter().map(|d| crate::disk::by_itself(d.number as i64, &d.name, d.size, d.removable, &d.letters)).collect();
    s.drives = undelete::drives();
    if in_recovery() {
        // the recovery environment itself, in memory
        s.drives.retain(|d| !d.system);
    }
    step(tr!("正在找 Windows…"));
    for d in s.drives.iter().filter(|d| !d.raw && d.block.is_empty()) {
        let root = PathBuf::from(&d.id);
        if root.join(r"Windows\System32\config").is_dir() {
            // the running Windows' clock is the one here
            let zone = Zone((d.system && !in_recovery()).then(|| -chrono::Local::now().offset().local_minus_utc() / 60));
            s.windows.push(Installed { volume: d.id.clone(), letter: d.letter.clone(), root, zone, ..Default::default() });
        }
    }
    let mut found = about_disks(&s.disks, &s.drives, in_recovery());
    let several = s.windows.len() > 1;
    for w in &mut s.windows {
        step(tr!("正在看 {drive} 上的 Windows…", drive = place(&w.letter)));
        let mut own = study(w, &mut s.unread);
        if several {
            own.iter_mut().for_each(|f| f.title = tr!("{e}（{drive}）", e = f.title, drive = place(&w.letter)));
        }
        found.extend(own);
        if let Some(d) = s.drives.iter().find(|d| d.id == w.volume).filter(|d| d.free < 1 << 30) {
            found.push(finding(
                "full",
                if d.free < 200 << 20 { Weight::Bad } else { Weight::Warn },
                tr!("Windows 所在的 {drive} 快满了", drive = place(&d.letter)),
                tr!("只剩 {free}。Windows 启动和更新都需要空间，满了可能开不了机。", free = if d.free == 0 { "0 KB".into() } else { fmt_size(d.free) }),
                &[tr!("用“复制文件”把大的文件存到别的盘，再腾出几 GB 空间")],
            ));
        }
    }
    if !s.windows.is_empty() && s.admin {
        found.extend(boot_files(&s));
    }
    found.sort_by_key(|f| f.weight);
    s.findings = found;
    if !s.admin {
        s.unread.push(tr!("没有管理员权限：硬盘健康、启动分区和部分记录读不了"));
    }
    log(&format!(
        "Rescue check: {} disks, {} volumes, {} Windows, found {:?}, not read {}",
        s.disks.len(),
        s.drives.len(),
        s.windows.len(),
        s.findings.iter().map(|f| f.id).collect::<Vec<_>>(),
        s.unread.len()
    ));
    s
}

fn place(letter: &str) -> String {
    if letter.is_empty() { tr!("没有盘符的分区") } else { letter.into() }
}

fn about_disks(disks: &[Disk], drives: &[Drive], recovery: bool) -> Vec<Finding> {
    let mut out = vec![];
    let own: Vec<&Disk> = disks.iter().filter(|d| !d.removable && !d.usb && d.size > 0).collect();
    if own.is_empty() && recovery {
        out.push(finding(
            "nodisk",
            Weight::Bad,
            tr!("看不到电脑里的硬盘"),
            tr!("这里只有 U 盘这类外接的盘。可能是硬盘坏了或者没插好，也可能是主板的存储模式（VMD、RST、RAID）需要这里没有的驱动。"),
            &[
                tr!("重启进 BIOS，看里面认不认得到这块硬盘"),
                tr!("认得到：多半是存储模式的问题。先弄清楚它以前是什么模式，别急着改，改错了 Windows 会一直蓝屏"),
                tr!("认不到：断电后把硬盘重新插一次；还是没有，就是硬盘或插槽坏了"),
            ],
        ));
    }
    for d in disks.iter().filter(|d| matches!(d.health.as_str(), "bad" | "warn")) {
        let bad = d.health == "bad";
        let steps = if bad {
            vec![
                tr!("先用“复制文件”把重要的文件存到别的盘，再做别的"),
                tr!("别在这块盘上跑启动修复、chkdsk 或重装：反复读写可能让它坏得更快"),
                tr!("换一块新硬盘"),
            ]
        } else {
            vec![tr!("重要的文件记得另外存一份")]
        };
        out.push(finding("disk", if bad { Weight::Bad } else { Weight::Warn }, tr!("硬盘“{name}”：{health}", name = d.model, health = d.health_text), d.problems.join(tr!("；").as_str()), &steps));
    }
    for d in drives {
        if d.locked {
            let id = key_id(d);
            let mut steps = vec![match id {
                Some(id) => tr!("恢复密钥一般存在微软账号里：用手机打开 aka.ms/myrecoverykey，找密钥 ID 是 {id} 开头的那一个", id),
                None => tr!("恢复密钥一般存在微软账号里：用手机打开 aka.ms/myrecoverykey"),
            }];
            if !d.letter.is_empty() {
                steps.push(tr!("在命令提示符里输入（密钥是 48 位数字）：manage-bde -unlock {drive} -RecoveryPassword 密钥", drive = d.letter));
                steps.push(tr!("解锁后点“重新检查”"));
            }
            out.push(finding("locked", Weight::Bad, tr!("{drive} 被 BitLocker 锁着", drive = place(&d.letter)), tr!("这是加密，不是故障。解锁之前，里面的文件和 Windows 的记录都读不了。"), &steps));
        } else if d.raw && !d.removable && !(d.letter.is_empty() && d.was.is_empty()) {
            // Windows gives its own partitions a letter, damaged or not: one without a letter and of an unknown
            // format is another system's, Linux' for example
            let detail = if d.was.is_empty() {
                tr!("Windows 打不开它，也认不出它原来的格式。")
            } else {
                tr!("Windows 打不开它，但它原来的格式（{fs}）还认得出来，里面的文件多半还在。", fs = d.was)
            };
            out.push(finding(
                "raw",
                Weight::Bad,
                tr!("{drive} 的文件系统坏了", drive = place(&d.letter)),
                detail,
                &[tr!("先别格式化，也先别跑 chkdsk"), tr!("把硬盘接到能开机的电脑上，用机灵的“数据恢复”把文件找出来")],
            ));
        }
    }
    let windows = drives.iter().any(|d| !d.raw && !d.locked && Path::new(&d.id).join(r"Windows\System32\config").is_dir());
    if !windows && !own.is_empty() && out.iter().all(|f| !matches!(f.id, "locked" | "raw")) {
        out.push(finding(
            "nowindows",
            Weight::Bad,
            tr!("没找到 Windows"),
            tr!("硬盘读得到，但哪个分区里都没有 Windows。它的分区可能被删掉或者格式化了。"),
            &[tr!("里面有要紧的文件：先别重装，把硬盘接到能开机的电脑上，用机灵的“数据恢复”找")],
        ));
    }
    out
}

/// The start of the recovery key's ID, which tells the account's keys apart. manage-bde's text is in the language of
/// Windows, the ID isn't.
fn key_id(d: &Drive) -> Option<String> {
    let drive = if d.letter.is_empty() { d.id.trim_end_matches('\\') } else { &d.letter };
    let o = util::run("manage-bde", &["-protectors", "-get", drive, "-Type", "RecoveryPassword"], Duration::from_secs(20)).ok()?;
    first_guid(&o.stdout)
}

fn first_guid(text: &str) -> Option<String> {
    text.split('{').skip(1).find_map(|s| {
        let id = s.split('}').next().filter(|i| i.len() == 36)?;
        let ok = id.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && id.chars().all(|c| c == '-' || c.is_ascii_hexdigit());
        ok.then(|| id[..8].to_uppercase())
    })
}

/// On a PC with UEFI the board starts Windows from a small FAT partition.
fn boot_files(s: &Seen) -> Option<Finding> {
    use windows::Win32::System::SystemInformation::{FirmwareTypeUefi, GetFirmwareType, FIRMWARE_TYPE};
    let mut kind = FIRMWARE_TYPE::default();
    if unsafe { GetFirmwareType(&mut kind) }.is_err() || kind != FirmwareTypeUefi {
        return None;
    }
    let has = |v: &String| {
        let boot = Path::new(v).join(r"EFI\Microsoft\Boot");
        let good = |name: &str, head: &[u8]| match head_of(&boot.join(name)) {
            Ok(b) => b.starts_with(head),
            // a running Windows keeps its BCD to itself
            Err(e) => !gone(&e),
        };
        good("bootmgfw.efi", b"MZ") && good("BCD", b"regf")
    };
    if undelete::volume_ids().iter().any(has) {
        return None;
    }
    let steps = match s.windows.iter().find(|w| !w.letter.is_empty()) {
        Some(w) => vec![tr!("先试恢复环境里的“启动修复”"), tr!("还不行，就在命令提示符里输入：bcdboot {drive}\\Windows", drive = w.letter)],
        None => vec![tr!("先试恢复环境里的“启动修复”")],
    };
    Some(finding("boot", Weight::Bad, tr!("Windows 的启动文件不见了或者坏了"), tr!("没找到完整的 EFI 启动文件，所以主板不知道该从哪里启动 Windows。"), &steps))
}

fn gone(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{InvalidData, NotFound, UnexpectedEof};
    matches!(e.kind(), InvalidData | NotFound | UnexpectedEof)
}

/// The first 4 KB; an empty file is the error `UnexpectedEof`.
fn head_of(p: &Path) -> std::io::Result<[u8; 4096]> {
    use std::io::Read;
    let mut b = [0u8; 4096];
    let mut f = std::fs::File::open(p)?;
    let mut n = 0;
    while n < b.len() {
        match f.read(&mut b[n..])? {
            0 => break,
            k => n += k,
        }
    }
    if n == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(b)
}

// ------------------------------------------------------------------ one Windows

fn study(w: &mut Installed, unread: &mut Vec<String>) -> Vec<Finding> {
    let mut out = vec![];
    let dir = w.root.join("Windows");
    let config = dir.join(r"System32\config");
    let (mut broken, mut closed, mut hives) = (vec![], vec![], BTreeMap::new());
    for name in ["SYSTEM", "SOFTWARE", "SAM", "SECURITY", "DEFAULT"] {
        let p = config.join(name);
        let r = if matches!(name, "SYSTEM" | "SOFTWARE") { Hive::open(&p).map(Some) } else { head_of(&p).and_then(|b| if b.starts_with(b"regf") { Ok(None) } else { Err(std::io::ErrorKind::InvalidData.into()) }) };
        match r {
            Ok(Some(h)) => {
                hives.insert(name, h);
            }
            Ok(None) => {}
            Err(e) if gone(&e) => broken.push(name),
            // the running Windows' own, or no rights
            Err(_) => closed.push(name),
        }
    }
    if !closed.is_empty() {
        unread.push(tr!("{drive} 上 Windows 的注册表文件（{list}）。这个 Windows 正在运行的话就是这样", drive = place(&w.letter), list = closed.join(tr!("、").as_str())));
    }
    if !broken.is_empty() {
        out.push(finding(
            "registry",
            Weight::Bad,
            tr!("Windows 的注册表文件坏了"),
            tr!("{list} 是空的、坏了或者不见了，没有它们 Windows 开不了机。", list = broken.join(tr!("、").as_str())),
            &[tr!("先用“复制文件”把重要的文件存到别的盘"), tr!("再试“系统还原”，退回到以前的还原点"), tr!("没有还原点，就只能重装 Windows")],
        ));
    }
    w.behind = hives.values().any(Hive::behind);
    let system = hives.get("SYSTEM");
    let set = system.and_then(|h| Some(format!("ControlSet{:03}", h.key("Select")?.dword("Current")?)));
    let current = system.zip(set.as_deref()).and_then(|(h, s)| h.key(s));
    if let Some(cs) = &current {
        w.zone = Zone(at(cs, r"Control\TimeZoneInformation").and_then(|k| k.dword("ActiveTimeBias")).map(|b| b as i32));
        w.computer = at(cs, r"Control\ComputerName\ComputerName").and_then(|k| k.text("ComputerName")).unwrap_or_default();
        out.extend(boot_drivers(&dir, cs));
    }
    if let Some(h) = hives.get("SOFTWARE") {
        w.name = h.key(r"Microsoft\Windows NT\CurrentVersion").map(|k| windows_name(&k)).unwrap_or_default();
        w.updates = h.key(r"Microsoft\Windows\CurrentVersion\Component Based Servicing\Packages").map(|k| updates(&k));
    }
    if dir.join(r"WinSxS\pending.xml").exists() {
        out.push(finding(
            "pending",
            Weight::Warn,
            tr!("有一次 Windows 更新没装完"),
            tr!("Windows 里还留着没做完的更新（pending.xml）。平时还能开机的话，它多半只是在等重启；装完更新就开不了机的话，常常就是它。"),
            // a PC that still starts has it too, while an update waits for the restart: starting it comes first
            &[tr!("先正常开机一次，让它接着装完；能开机，下面两条就不用做"), uninstall_updates(), tr!("不行再试“系统还原”")],
        ));
    }
    let log = events(&dir);
    // Windows writes the time of these only now and then: on the 13900KS the registry's was a week old
    let written = || [config.join("SYSTEM"), dir.join(r"System32\winevt\Logs\System.evtx"), dir.join("bootstat.dat")].iter().filter_map(|p| modified(p)).max();
    w.last = log.as_ref().ok().and_then(|l| l.0).or_else(written);
    w.crashes = crashes(&dir);
    if w.crashes.is_none() {
        unread.push(tr!("蓝屏留下的记录"));
    }
    w.drivers = drivers(&dir);
    w.repair = std::fs::read(dir.join(r"System32\LogFiles\Srt\SrtTrail.txt")).ok().map(|b| root_cause(&plain_text(&b))).unwrap_or_default();
    out.extend(of_crashes(w));
    match log {
        Ok((_, xml)) => out.extend(of_events(&xml, &w.zone)),
        Err(e) => {
            util::log(&format!("rescue: event log: {e}"));
            unread.push(tr!("Windows 的事件日志"));
        }
    }
    out
}

fn uninstall_updates() -> String {
    tr!("在恢复环境里选“疑难解答 → 高级选项 → 卸载更新”，先卸载最新的质量更新")
}

fn at<'a>(k: &Key<'a>, path: &str) -> Option<Key<'a>> {
    path.split('\\').try_fold(k.clone(), |k, name| k.sub(name))
}

/// A time as Windows stores it, in seconds since 1970; `undelete::filetime` gives the clock's here.
fn utc(t: u64) -> Option<i64> {
    i64::try_from(t / 10_000_000).ok()?.checked_sub(11_644_473_600).filter(|s| *s > 0)
}

fn modified(p: &Path) -> Option<i64> {
    seconds(std::fs::metadata(p).ok()?.modified().ok()?)
}

fn seconds(t: std::time::SystemTime) -> Option<i64> {
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs() as i64)
}

fn windows_name(k: &Key) -> String {
    let build = k.text("CurrentBuild").unwrap_or_default();
    let mut name = k.text("ProductName").unwrap_or_default();
    // Windows 11 still calls itself 10 there
    if build.parse::<u32>().is_ok_and(|b| b >= 22000) {
        name = name.replacen("Windows 10", "Windows 11", 1);
    }
    let number = k.dword("UBR").map(|u| format!("{build}.{u}")).unwrap_or(build);
    [name, k.text("DisplayVersion").unwrap_or_default(), if number.is_empty() { number } else { format!("({number})") }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The newest installed updates: Windows' own packages, one for each KB, and the monthly one, which has only a build.
fn updates(k: &Key) -> Vec<(i64, String)> {
    const INSTALLED: u32 = 0x70;
    let mut out: Vec<(i64, String)> = vec![];
    for p in k.subs() {
        let name = p.name();
        let Some(rest) = name.strip_prefix("Package_for_") else { continue };
        if p.dword("CurrentState") != Some(INSTALLED) {
            continue;
        }
        let (Some(hi), Some(lo)) = (p.dword("InstallTimeHigh"), p.dword("InstallTimeLow")) else { continue };
        let Some(when) = utc((hi as u64) << 32 | lo as u64) else { continue };
        let version = rest.rsplit('~').next().unwrap_or_default().split('.').take(2).collect::<Vec<_>>().join(".");
        let what = match rest.split('~').next().unwrap_or_default() {
            "RollupFix" => tr!("每月的累积更新，{build}", build = version),
            "ServicingStack" => continue,
            n if n.starts_with("KB") => n.to_string(),
            _ => continue,
        };
        if !out.iter().any(|o| o.1 == what) {
            out.push((when, what));
        }
    }
    out.sort_by_key(|o| std::cmp::Reverse(o.0));
    out.truncate(6);
    out
}

/// Where a service's `ImagePath` lies on this disk.
fn driver_file(windows: &Path, service: &str, image: Option<&str>) -> Option<PathBuf> {
    let Some(image) = image.map(|i| i.trim().trim_matches('"')).filter(|i| !i.is_empty()) else {
        return Some(windows.join(format!(r"System32\drivers\{service}.sys")));
    };
    let low = image.to_lowercase();
    let inside = ["\\systemroot\\", "%systemroot%\\", "system32\\"].iter().find(|p| low.starts_with(**p));
    if let Some(p) = inside {
        return Some(windows.join(if *p == "system32\\" { image } else { image.get(p.len()..)? }));
    }
    // `\??\C:\Windows\…`: the letter it had when Windows ran
    let path = image.strip_prefix(r"\??\").unwrap_or(image);
    if path.get(1..3) != Some(":\\") {
        return None;
    }
    Some(windows.parent()?.join(path.get(3..)?))
}

/// Drivers Windows loads before it can read its disk: with one of them gone it stops with 0x7B or 0xC0000098.
fn boot_drivers(windows: &Path, cs: &Key) -> Vec<Finding> {
    let Some(services) = cs.sub("Services") else { return vec![] };
    let all = services.subs();
    let (mut missing, mut out) = (vec![], vec![]);
    for s in &all {
        const BOOT: u32 = 0;
        if s.dword("Start") != Some(BOOT) || !matches!(s.dword("Type"), Some(1 | 2)) {
            continue;
        }
        let name = s.name();
        let Some(p) = driver_file(windows, &name, s.text("ImagePath").as_deref()) else { continue };
        match head_of(&p) {
            Ok(b) if b.starts_with(b"MZ") => {}
            Ok(_) => missing.push(name),
            Err(e) if gone(&e) => missing.push(name),
            Err(_) => {}
        }
    }
    if !missing.is_empty() {
        out.push(finding(
            "driver",
            Weight::Warn,
            tr!("开机要用的驱动文件不见了或者坏了"),
            tr!("{list}。Windows 启动时加载它们，缺了就可能蓝屏或者转圈。", list = missing.join(tr!("、").as_str())),
            &[tr!("先试“系统还原”，再试“启动修复”"), uninstall_updates()],
        ));
    }
    // a filter every disk or volume passes through, whose driver an uninstaller took away
    const CLASSES: [&str; 5] = ["{4d36e967-e325-11ce-bfc1-08002be10318}", "{71a27cdd-812a-11d0-bec7-08002be2092f}", "{4d36e96a-e325-11ce-bfc1-08002be10318}", "{4d36e97b-e325-11ce-bfc1-08002be10318}", "{4d36e97d-e325-11ce-bfc1-08002be10318}"];
    let mut stray: Vec<String> = CLASSES
        .iter()
        .filter_map(|c| at(cs, &format!(r"Control\Class\{c}")))
        .flat_map(|k| [k.texts("UpperFilters"), k.texts("LowerFilters")].concat())
        .filter(|f| !all.iter().any(|s| s.name().eq_ignore_ascii_case(f)))
        .collect();
    stray.sort();
    stray.dedup();
    if !stray.is_empty() {
        out.push(finding(
            "filter",
            Weight::Bad,
            tr!("硬盘要经过一个已经不在的驱动"),
            tr!("注册表里还登记着磁盘过滤驱动 {list}，但它已经不在了，Windows 启动时会蓝屏 0x7B。多半是杀毒软件或硬盘工具没卸载干净。", list = stray.join(tr!("、").as_str())),
            &[tr!("先试“系统还原”，退回到卸载那个软件之前")],
        ));
    }
    out
}

/// Third-party driver packages by when they came onto this PC. Windows' own have a copy of their INF under its name.
fn drivers(windows: &Path) -> Option<Vec<(i64, String)>> {
    let all = std::fs::read_dir(windows.join(r"System32\DriverStore\FileRepository")).ok()?;
    let mut found: Vec<(i64, PathBuf, String)> = all
        .flatten()
        .filter(|d| d.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|d| {
            let folder = d.file_name().to_string_lossy().into_owned();
            let inf = folder.split_once(".inf_").map(|x| format!("{}.inf", x.0))?;
            let when = seconds(d.metadata().ok()?.created().ok()?)?;
            (!windows.join("INF").join(&inf).exists()).then(|| (when, d.path().join(&inf), inf))
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    let list = found.into_iter().take(6).map(|(when, p, inf)| {
        let text = plain_text(&std::fs::read(p).unwrap_or_default());
        let what = [inf_value(&text, "Provider"), inf_value(&text, "Class"), inf_value(&text, "DriverVer").rsplit(',').next().unwrap_or_default().trim().to_string()];
        (when, format!("{}  {inf}", what.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")))
    });
    Some(list.collect())
}

/// A value of the INF's [Version] section, with `%name%` looked up in [Strings].
fn inf_value(inf: &str, key: &str) -> String {
    let get = |section: &str, key: &str| {
        let mut inside = false;
        for l in inf.lines().map(str::trim) {
            if let Some(s) = l.strip_prefix('[') {
                inside = s.split(']').next().is_some_and(|s| s.trim().eq_ignore_ascii_case(section));
            } else if inside
                && let Some((k, v)) = l.split_once('=')
                && k.trim().eq_ignore_ascii_case(key)
            {
                let v = v.trim();
                let v = if let Some(q) = v.strip_prefix('"') { q.split('"').next() } else { v.split(';').next() };
                return v.unwrap_or_default().trim().to_string();
            }
        }
        String::new()
    };
    let v = get("Version", key);
    match v.strip_prefix('%').and_then(|v| v.strip_suffix('%')) {
        Some(name) => get("Strings", name),
        None => v,
    }
}

fn plain_text(b: &[u8]) -> String {
    match b {
        [0xFF, 0xFE, rest @ ..] => utf16(rest),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // SrtTrail.txt has no mark in front
        [_, 0, _, 0, ..] => utf16(b),
        _ => String::from_utf8_lossy(b).into_owned(),
    }
}

/// What Startup Repair found last. Its log is in the language of the recovery environment, but always built the same
/// way: a title, a line of dashes, and below it some lines about one test, or a single line, the cause. Only the
/// titles of tests and causes end with a colon.
fn root_cause(log: &str) -> String {
    let lines: Vec<&str> = log.lines().map(str::trim).collect();
    let dashes = |l: &str| l.len() > 5 && l.chars().all(|c| c == '-');
    let cause = |i: usize| {
        let (next, after) = (lines.get(i + 1)?, lines.get(i + 2).copied().unwrap_or_default());
        let one = dashes(lines[i]) && lines[i - 1].ends_with([':', '：']) && !next.is_empty() && !dashes(next) && after.is_empty(); // i18n-ignore
        one.then(|| next.chars().take(300).collect::<String>())
    };
    (1..lines.len()).rev().find_map(cause).unwrap_or_default()
}

// ------------------------------------------------------------------ blue screens

fn crashes(windows: &Path) -> Option<Vec<Crash>> {
    let dir = match std::fs::read_dir(windows.join("Minidump")) {
        Ok(d) => Some(d),
        // Windows makes the folder with the first one
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    let mut files: Vec<PathBuf> = dir.into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dmp"))).collect();
    files.push(windows.join("MEMORY.DMP"));
    let mut out: Vec<Crash> = vec![];
    for p in files {
        match dump(&p) {
            Ok(Some(mut c)) if !out.iter().any(|o| (o.when - c.when).abs() < 120 && o.code == c.code) => {
                c.windows_own = windows_own(windows, &c.module);
                out.push(c);
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.when));
    out.truncate(20);
    Some(out)
}

/// Whether a driver named in a dump is a file of Microsoft's in this Windows. The name comes out of the dump, so only
/// a bare one is looked up.
fn windows_own(windows: &Path, module: &str) -> bool {
    let bare = !module.is_empty() && !module.contains(['\\', '/', ':']);
    bare && [r"System32\drivers", "System32"].iter().map(|d| windows.join(d).join(module)).any(|p| p.is_file() && util::version_string(&p.to_string_lossy(), "CompanyName") == "Microsoft Corporation")
}

fn dump(p: &Path) -> std::io::Result<Option<Crash>> {
    use std::io::Read;
    // a small dump has a few hundred KB up to a few MB; of a full one only the head is wanted
    let mut b = vec![];
    std::fs::File::open(p)?.take(16 << 20).read_to_end(&mut b)?;
    Ok(of_dump(&b))
}

/// DUMP_HEADER64, and for a small dump the list of drivers behind it (TRIAGE_DUMP64).
fn of_dump(b: &[u8]) -> Option<Crash> {
    const TRIAGE: u32 = 4;
    if !b.starts_with(b"PAGEDU64") {
        return None;
    }
    let code = crate::hw::plain_code(u32_at(b, 0x38)? as u64);
    let mut params = [0u64; 4];
    for (i, p) in params.iter_mut().enumerate() {
        *p = u64_at(b, 0x40 + 8 * i)?;
    }
    let mut c = Crash { when: utc(u64_at(b, 0xFA8)?)?, code, params, ..Default::default() };
    // Microsoft's bug check reference: which parameter is an address in the driver that was running
    let ip = match code {
        0x0A | 0xD1 => params[3],
        0x50 => params[2],
        0x1E | 0x3B | 0x7E | 0x8E | 0x116 => params[1],
        _ => 0,
    };
    if ip != 0 && u32_at(b, 0xF98) == Some(TRIAGE) {
        c.module = module_at(b, ip).unwrap_or_default();
    }
    Some(c)
}

fn module_at(b: &[u8], ip: u64) -> Option<String> {
    const ONE: usize = 0x90;
    let (list, n) = (u32_at(b, 0x2030)? as usize, u32_at(b, 0x2034)? as usize);
    (0..n.min(2000)).find_map(|i| {
        let e = list.checked_add(i * ONE)?;
        let (base, size) = (u64_at(b, e + 0x38)?, u32_at(b, e + 0x48)? as u64);
        if ip.checked_sub(base)? >= size {
            return None;
        }
        // its name: a length in characters, then the characters
        let at = u32_at(b, e)? as usize;
        let len = u32_at(b, at)? as usize;
        Some(utf16(b.get(at + 4..at + 4 + len.min(64) * 2)?).split('\0').next()?.to_string()).filter(|n| !n.is_empty())
    })
}

/// Codes that unstable memory leaves as well as a driver that writes to the wrong place.
const MEMORY: [u64; 17] = [0x18, 0x19, 0x1A, 0x1E, 0x3B, 0x4E, 0x50, 0x7E, 0x7F, 0x8E, 0xC2, 0xFC, 0x109, 0x139, 0x13A, 0x154, 0x1A1];

/// What a stop code usually comes from, and what helps.
fn meaning(c: &Crash) -> (String, Vec<String>) {
    let safe = || tr!("在恢复环境里选“疑难解答 → 高级选项 → 启动设置”，重启后按 4 进安全模式，卸载最近装的驱动或软件");
    let defaults = || tr!("进 BIOS 恢复默认设置，取消超频和内存的 XMP / EXPO");
    if crate::hw::bit_flip(c.code, &c.params) {
        return (tr!("处理器要执行的地址只差一个二进制位，这是硬件不稳定的典型特征，不是哪个驱动写错了。"), vec![defaults(), tr!("有几根内存条的话，只留一根，换着试")]);
    }
    match c.code {
        0x7B => (
            tr!("Windows 启动时找不到自己所在的硬盘：BIOS 里的存储模式（AHCI、RAID、VMD）被改过，存储驱动坏了，或者硬盘本身有问题。"),
            vec![tr!("最近清过 BIOS 或者改过设置的话，把存储模式改回原来的"), uninstall_updates(), tr!("再试“系统还原”")],
        ),
        0x24 | 0x77 | 0x7A | 0xED => (
            tr!("Windows 读不出硬盘上自己的文件：文件系统坏了，或者硬盘快坏了。"),
            vec![tr!("先用“复制文件”把重要的文件存到别的盘"), tr!("硬盘健康没问题的话，再在命令提示符里用 chkdsk 加 /f 修复这个分区")],
        ),
        0x51 | 0x6B | 0x74 | 0xEF | 0xC000_021A => (
            tr!("Windows 自己的系统文件或注册表坏了，常见于更新没装完，或者突然断电之后。"),
            vec![uninstall_updates(), tr!("再试“系统还原”和“启动修复”")],
        ),
        0xEA | 0x10E | 0x113 | 0x116 | 0x117 | 0x119 => (tr!("显卡或者显卡驱动出了问题。"), vec![safe(), tr!("断电后把显卡重新插一次；有核显的话，拔掉独立显卡再试")]),
        0x9C | 0x101 | 0x124 => (
            tr!("硬件自己报了错，一般是处理器、内存、主板或者供电的问题，重装 Windows 解决不了。"),
            vec![defaults(), tr!("有几根内存条的话，只留一根，换着试")],
        ),
        0x0A | 0x9F | 0xD1 | 0x133 => (tr!("多半是某个驱动的问题。"), vec![safe(), tr!("再试“系统还原”")]),
        code if MEMORY.contains(&code) => (tr!("内存不稳定，或者某个驱动写错了内存。"), vec![defaults(), safe()]),
        _ => (tr!("机灵没有这个代码的现成解释，可以在微软的网站上搜它。"), vec![]),
    }
}

/// How many blue screens with one of the memory's codes came within a fortnight, the newest included, and how many
/// different codes they had. One broken driver keeps leaving the same code; damaged data turns up anywhere (7700X,
/// 2026-12-23 to 12-26: 0x7E, 0x4E, 0x7E).
fn mixed(all: &[Crash], within: i64) -> Option<(usize, usize)> {
    let newest = all.first().filter(|c| MEMORY.contains(&c.code))?;
    let near: Vec<u64> = all.iter().filter(|c| newest.when - c.when <= within && MEMORY.contains(&c.code)).map(|c| c.code).collect();
    let kinds = near.iter().collect::<std::collections::HashSet<_>>().len();
    (near.len() > 2 && kinds > 1).then_some((near.len(), kinds))
}

/// The newest blue screen, when it was among the last things that happened on this Windows.
fn of_crashes(w: &Installed) -> Vec<Finding> {
    const RECENT: i64 = 14 * 86400;
    let all = w.crashes.as_deref().unwrap_or_default();
    let Some(c) = all.first() else { return vec![] };
    if w.last.is_some_and(|l| l - c.when > RECENT) {
        return vec![];
    }
    let (why, mut steps) = meaning(c);
    let mut detail = vec![tr!("时间是 {time}。", time = w.zone.text(c.when)), why];
    if !c.module.is_empty() && !crate::hw::bit_flip(c.code, &c.params) {
        detail.push(if c.windows_own {
            tr!("出错的地方在 {module} 里。这是 Windows 自己的文件，多半是别的驱动或者不稳定的硬件连累了它。", module = c.module)
        } else {
            tr!("出错的地方在 {module} 里，先怀疑它，但不一定就是它的错。", module = c.module)
        });
    }
    let same = all.iter().filter(|o| o.code == c.code).count();
    if same > 1 {
        detail.push(tr!("同样的代码一共留下了 {n} 次记录。", n = same));
    }
    if let Some((n, kinds)) = mixed(all, RECENT) {
        detail.push(tr!("两周内这样的蓝屏有 {n} 次，代码有 {kinds} 种：这更像内存或处理器不稳定，不像某一个驱动的问题。", n, kinds));
    }
    steps.dedup();
    vec![finding("crash", Weight::Warn, tr!("最近一次蓝屏：{code}", code = crate::hw::stop_text(c.code)), sentences(&detail), &steps)]
}

fn sentences(all: &[String]) -> String {
    all.join(if matches!(crate::i18n::current(), "zh-CN" | "zh-TW" | "ja") { "" } else { " " })
}

// ------------------------------------------------------------------ the event log

/// The time of the last event, and the events that matter of the 30 days before it, newest first, as wevtutil prints
/// them. Read from a copy: the event log service opens the file it is given, and this one belongs to the PC.
/// Ntfs 130 isn't asked for: it says that the file system "has now been repaired", which is no error (7700X, 2026-12-26).
fn events(windows: &Path) -> Result<(Option<i64>, String), String> {
    const MOST: u64 = 256 << 20;
    let from = windows.join(r"System32\winevt\Logs\System.evtx");
    let size = std::fs::metadata(&from).map_err(|e| e.to_string())?.len();
    if size > MOST {
        return Err(format!("{} large", fmt_size(size)));
    }
    // the recovery environment's own drive lies in memory and may be too small
    let mut copy = PathBuf::new();
    let mut copied = Err(String::new());
    for dir in [std::env::temp_dir(), util::data_dir()] {
        copy = dir.join(format!("rigwise-rescue-{}.evtx", std::process::id()));
        copied = std::fs::copy(&from, &copy).map_err(|e| e.to_string());
        if copied.is_ok() {
            break;
        }
        let _ = std::fs::remove_file(&copy);
    }
    let ask = |query: String, most: u32| {
        let o = util::run("wevtutil", &["qe", &copy.to_string_lossy(), "/lf:true", &format!("/q:{query}"), "/f:xml", "/rd:true", &format!("/c:{most}")], Duration::from_secs(60))?;
        match o {
            o if o.timed_out => Err("timed out".to_string()),
            o if !o.ok() => Err(format!("exit {:?}: {}", o.code, o.stderr.trim())),
            o => Ok(o.stdout),
        }
    };
    let r = copied.and_then(|_| {
        let last = event_time(&ask("*".into(), 1)?);
        let since = last.and_then(|l| chrono::DateTime::from_timestamp(l - 30 * 86400, 0)).map(|t| t.format(" and TimeCreated[@SystemTime>='%Y-%m-%dT%H:%M:%S.000Z']").to_string()).unwrap_or_default();
        let sources = "(Provider[@Name='Microsoft-Windows-WHEA-Logger'] or (Provider[@Name='Microsoft-Windows-Kernel-Power'] and EventID=41) \
            or (Provider[@Name='disk'] and (EventID=7 or EventID=11 or EventID=51 or EventID=52 or EventID=153)) \
            or ((Provider[@Name='storahci'] or Provider[@Name='stornvme'] or Provider[@Name='iaStorVD'] or Provider[@Name='iaStorAVC']) and EventID=129) \
            or ((Provider[@Name='Ntfs'] or Provider[@Name='Microsoft-Windows-Ntfs']) and (EventID=55 or EventID=131)))";
        Ok((last, ask(format!("*[System[{sources}{since}]]"), 1000)?))
    });
    let _ = std::fs::remove_file(&copy);
    r
}

fn event_time(e: &str) -> Option<i64> {
    let t = e.split("SystemTime='").nth(1)?.get(..19)?;
    Some(chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S").ok()?.and_utc().timestamp())
}

/// The disk an event names, `\Device\Harddisk0\DR0`, as Windows counted then. None for one plugged in later, whose two
/// numbers differ: a stick that is pulled out, or a virtual disk that is closed, leaves such errors too (13900KS,
/// 2026-12-31: 47 of 49).
fn fixed_disk(e: &str) -> Option<u32> {
    let mut n = e.split("Harddisk").nth(1)?.splitn(2, "\\DR").map(|s| s.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok());
    let (disk, device) = (n.next()??, n.next()??);
    (disk == device).then_some(disk)
}

fn of_events(xml: &str, zone: &Zone) -> Vec<Finding> {
    let mut out = vec![];
    let of = |names: &[&str]| xml.split("<Event ").skip(1).filter(|e| names.iter().any(|n| e.contains(&format!("<Provider Name='{n}'")))).map(|e| format!("<Event {e}")).collect::<Vec<_>>();
    let time = |e: &str| event_time(e).map(|t| zone.text(t)).unwrap_or_default();
    let mut disk = of(&["disk"]);
    disk.retain(|e| fixed_disk(e).is_some());
    let mut which: Vec<String> = disk.iter().filter_map(|e| fixed_disk(e)).map(|n| format!("Harddisk{n}")).collect();
    which.sort();
    which.dedup();
    disk.extend(of(&["storahci", "stornvme", "iaStorVD", "iaStorAVC", "Ntfs", "Microsoft-Windows-Ntfs"]));
    if let Some(newest) = disk.iter().max_by_key(|e| event_time(e)) {
        let mut detail = vec![tr!("最近一次在 {time}。可能是硬盘、数据线或者接口的问题。", time = time(newest))];
        if !which.is_empty() {
            detail.push(tr!("记录里写的是 {disks}（Windows 当时的编号，0 一般是它自己所在的盘）。", disks = which.join(tr!("、").as_str())));
        }
        let steps = [tr!("先用“复制文件”把重要的文件存到别的盘"), tr!("SATA 硬盘换一根数据线、换个接口再看")];
        out.push(finding(
            "storage",
            if disk.len() < 3 { Weight::Note } else { Weight::Warn },
            tr!("Windows 最近一个月记录过 {n} 次硬盘或文件系统出错", n = disk.len()),
            sentences(&detail),
            if disk.len() < 3 { &[] } else { &steps },
        ));
    }
    let (n, newest) = crate::whea::fatal(&of(&["Microsoft-Windows-WHEA-Logger"]).concat());
    if n > 0 {
        out.push(finding(
            "hardware",
            Weight::Warn,
            tr!("Windows 最近一个月记录过 {n} 次致命的硬件错误", n),
            tr!("最近一次在 {time}。这是处理器、内存、主板或者插着的卡报的，重装 Windows 解决不了。", time = newest.map(|t| zone.text(t.timestamp())).unwrap_or_default()),
            &[tr!("进 BIOS 恢复默认设置，取消超频和内存的 XMP / EXPO")],
        ));
    }
    let r = crate::hw::parse_kp41(&of(&["Microsoft-Windows-Kernel-Power"]).concat(), false);
    if r.n > 0 {
        let time = r.last.map(|t| zone.text(t.timestamp())).unwrap_or_default();
        let detail = if r.bsod == 0 { tr!("都没有蓝屏，最近一次在 {time}。可能是死机，也可能是断电。", time) } else { tr!("其中 {bs} 次先出现了蓝屏，最近一次在 {time}。", bs = r.bsod, time) };
        out.push(finding("restarts", Weight::Note, tr!("最近一个月有 {n} 次没有正常关机", n = r.n), detail, &[]));
    }
    out
}

// ------------------------------------------------------------------ the text

pub fn text(s: &Seen) -> String {
    let mut out: Vec<String> = vec![];
    let mut part = |title: String, lines: Vec<String>| {
        if !lines.is_empty() {
            out.push(format!("■ {title}\n{}", lines.join("\n")));
        }
    };
    let mut lines = vec![];
    for (i, f) in s.findings.iter().enumerate() {
        let mark = match f.weight {
            Weight::Bad => tr!("要紧"),
            Weight::Warn => tr!("注意"),
            Weight::Note => tr!("供参考"),
        };
        lines.push(format!("{}. [{mark}] {}", i + 1, f.title));
        if !f.detail.is_empty() {
            lines.push(format!("     {}", f.detail));
        }
        lines.extend(f.steps.iter().map(|s| format!("     → {s}")));
        lines.push(String::new());
    }
    if s.findings.iter().all(|f| f.weight == Weight::Note) {
        lines.push(tr!("没有查出会让 Windows 开不了机的问题。还是进不去的话，先试恢复环境里的“启动修复”，再试“卸载更新”。"));
    } else {
        lines.pop();
    }
    part(tr!("查出来的问题"), lines);

    let mut lines = vec![];
    for d in s.disks.iter().filter(|d| d.size > 0) {
        let mut about = vec![d.size_text.clone()];
        about.extend((!d.bus.is_empty()).then(|| d.bus.clone()));
        about.push(if d.alone {
            tr!("健康数据没有读（这个存储驱动收到请求可能蓝屏）")
        } else if d.health == "unknown" {
            tr!("健康数据读不到")
        } else {
            d.health_text.clone()
        });
        about.extend(d.life_left.map(|l| tr!("剩余寿命 {l}%", l)));
        about.extend(d.temp.map(|t| format!("{t} °C")));
        about.extend(d.power_on_hours.map(|h| tr!("通电 {h} 小时", h)));
        lines.push(tr!("{name}：{about}", name = if d.model.is_empty() { tr!("硬盘 {n}", n = d.index) } else { d.model.clone() }, about = about.join(tr!("，").as_str())));
    }
    for d in &s.drives {
        let mut about = vec![if d.locked { "BitLocker".into() } else if d.fs.is_empty() { tr!("打不开") } else { d.fs.clone() }, fmt_size(d.size)];
        if !d.raw && !d.locked {
            about.push(tr!("剩 {free}", free = fmt_size(d.free)));
        }
        let name = [place(&d.letter), d.label.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        lines.push(format!("     {name}  {}", about.join(tr!("，").as_str())));
    }
    part(tr!("硬盘和分区"), lines);

    let list = |z: &Zone, l: &[(i64, String)]| l.iter().map(|(t, what)| format!("     {}  {what}", z.text(*t))).collect::<Vec<_>>();
    for w in &s.windows {
        let mut lines = vec![if w.name.is_empty() { "Windows".into() } else { w.name.clone() }];
        if !w.computer.is_empty() {
            lines.push(tr!("电脑名：{name}", name = w.computer));
        }
        if let Some(t) = w.last {
            lines.push(tr!("最后一次使用：{time}", time = w.zone.text(t)));
        }
        if w.behind {
            lines.push(tr!("它没有正常关机，注册表最后的改动还没写进去，所以最近装的东西可能没列全。"));
        }
        if !w.repair.is_empty() {
            lines.push(tr!("“启动修复”上次的结论：{text}", text = w.repair));
        }
        let blue = w.crashes.as_ref().map(|all| all.iter().take(8).map(|c| (c.when, [crate::hw::stop_text(c.code), c.module.clone()].join(" ").trim().to_string())).collect::<Vec<_>>());
        for (title, l) in [(tr!("蓝屏记录"), &blue), (tr!("最近装上的 Windows 更新"), &w.updates), (tr!("最近装上的驱动"), &w.drivers)] {
            let l = l.as_deref();
            lines.push(match l {
                None => tr!("{what}：没读到", what = title),
                Some([]) => tr!("{what}：没有", what = title),
                Some(_) => tr!("{what}：", what = title),
            });
            lines.extend(list(&w.zone, l.unwrap_or_default()));
        }
        part(tr!("{drive} 上的 Windows", drive = place(&w.letter)), lines);
    }
    part(tr!("没读到的"), s.unread.iter().map(|u| format!("     {u}")).collect());
    out.join("\n\n")
}

/// The report's file: its head names the author, like every other report.
pub fn save(s: &Seen) -> Result<String, String> {
    let head = [
        tr!("机灵 RigWise {version}，救援模式", version = env!("CARGO_PKG_VERSION")),
        tr!("作者：{author}", author = util::AUTHOR),
        format!("https://{}", util::HOME),
    ]
    .join("\n");
    let computer = s.windows.iter().map(|w| util::safe_name(&w.computer)).find(|c| !c.is_empty()).unwrap_or_else(|| "PC".into());
    let p = crate::portable::rescue_report(&format!("{computer} {}.txt", util::stamp()), &format!("{head}\n\n{}\n", text(s))).map_err(|e| tr!("没能存下报告：{e}", e))?;
    log(&format!("Rescue report written, {} findings", s.findings.len()));
    Ok(p.to_string_lossy().into_owned())
}

// ------------------------------------------------------------------ copying files

/// A folder with the files in it: one of a user, or one that lies openly on a drive.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folder {
    /// which of `Files::parts`
    part: usize,
    /// "" = not one of a user's folders
    user: String,
    /// "Desktop", or "OneDrive\\Desktop"
    path: String,
    pub files: Vec<usize>,
    pub size: u64,
}

/// The files of one drive.
pub struct Part {
    drive: Drive,
    all: Vec<Lost>,
}

#[derive(Default)]
pub struct Files {
    parts: Vec<Part>,
    pub folders: Vec<Folder>,
    /// the drives whose files couldn't be read, and why
    pub unread: Vec<String>,
}

/// The files on the drives inside this PC, by folder. What Windows and programs keep for themselves stays out.
/// `step(drive, done, all)` answers false to stop.
pub fn files(s: &Seen, step: &mut dyn FnMut(&str, u64, u64) -> bool) -> Files {
    let mut out = Files::default();
    let windows = |d: &Drive| s.windows.iter().any(|w| w.volume == d.id);
    let inside: Vec<&Drive> = s.drives.iter().filter(|d| !d.raw && !d.locked && (windows(d) || !d.removable && !crate::imaging::on_usb(&d.id))).collect();
    let (mut from, others): (Vec<&Drive>, Vec<&Drive>) = inside.into_iter().partition(|d| d.fs == "NTFS");
    from.sort_by_key(|d| !windows(d));
    // without a letter it is the start partition
    for d in others.iter().filter(|d| !d.letter.is_empty() && !d.fs.is_empty()) {
        out.unread.push(tr!("{drive}：{e}", drive = place(&d.letter), e = tr!("格式是 {fs}，这里只能列出 NTFS 分区里的文件", fs = d.fs)));
    }
    for d in from {
        let name = place(&d.letter);
        match undelete::living(&d.id, &|f| wanted_file(f), &mut |done, all| step(&name, done, all)) {
            Ok(all) => {
                out.folders.extend(by_folder(&all, out.parts.len()));
                out.parts.push(Part { drive: d.clone(), all });
            }
            Err(e) => out.unread.push(tr!("{drive}：{e}", drive = name, e)),
        }
    }
    out
}

/// Not what every Windows has, and what it and programs make again.
fn wanted_file(f: &Lost) -> bool {
    const NOT: [&str; 11] = ["windows", "windows.old", "program files", "program files (x86)", "programdata", "system volume information", "recovery", "perflogs", "msocache", "config.msi", "boot"];
    const NOT_FILES: [&str; 7] = ["pagefile.sys", "hiberfil.sys", "swapfile.sys", "bootmgr", "bootnxt", "dumpstack.log", "dumpstack.log.tmp"];
    let mut way = f.folder.split('\\').map(str::to_lowercase);
    let (first, second, third) = (way.next().unwrap_or_default(), way.next().unwrap_or_default(), way.next().unwrap_or_default());
    let name = f.name.to_lowercase();
    if matches!(name.as_str(), "desktop.ini" | "thumbs.db") {
        return false;
    }
    match first.as_str() {
        "" => !NOT_FILES.contains(&name.as_str()),
        "users" if second.is_empty() => false,
        "users" => !["default", "default user", "all users"].contains(&second.as_str()) && third != "appdata" && !(third.is_empty() && name.starts_with("ntuser.")),
        // $Recycle.Bin, $WinREAgent, $Windows.~BT
        x => !x.starts_with('$') && !NOT.contains(&x),
    }
}

fn by_folder(all: &[Lost], part: usize) -> Vec<Folder> {
    let mut map: BTreeMap<(bool, String, String), Folder> = BTreeMap::new();
    for (i, f) in all.iter().enumerate() {
        let mut way = f.folder.split('\\');
        let first = way.next().unwrap_or_default();
        let (user, path) = if first.eq_ignore_ascii_case("Users") {
            let (user, folder) = (way.next().unwrap_or_default(), way.next().unwrap_or_default());
            // OneDrive's holds a desktop of its own, and may have a company's name behind it
            let path = match way.next() {
                Some(deeper) if folder.to_lowercase().starts_with("onedrive") => format!("{folder}\\{deeper}"),
                _ => folder.to_string(),
            };
            (user.to_string(), path)
        } else {
            (String::new(), first.to_string())
        };
        // the users' come first
        let e = map.entry((user.is_empty(), user.clone(), path.clone())).or_insert_with(|| Folder { part, user, path, ..Default::default() });
        e.files.push(i);
        e.size = e.size.saturating_add(f.size);
    }
    map.into_values().collect()
}

impl Files {
    pub fn name(&self, f: &Folder) -> String {
        const KNOWN: [(&str, &str); 6] = [("desktop", tk!("桌面")), ("documents", tk!("文档")), ("downloads", tk!("下载")), ("pictures", tk!("图片")), ("videos", tk!("视频")), ("music", tk!("音乐"))];
        let drive = place(&self.parts[f.part].drive.letter);
        // as `undelete` names a folder whose record is gone
        if f.path == "…" {
            return format!("{drive} {}", tr!("找不到原来文件夹的文件"));
        }
        if f.user.is_empty() {
            return if f.path.is_empty() { format!("{drive} {}", tr!("不在文件夹里的文件")) } else { format!("{drive}\\{}", f.path) };
        }
        let last = f.path.rsplit('\\').next().unwrap_or_default().to_lowercase();
        let own = KNOWN.iter().find(|k| k.0 == last).map(|k| crate::i18n::t(k.1));
        let folder = match own {
            _ if f.path.is_empty() => tr!("不在文件夹里的文件"),
            Some(k) if f.path.contains('\\') => format!("OneDrive / {k}"),
            Some(k) => k,
            None => f.path.clone(),
        };
        format!("{drive} {} / {folder}", f.user)
    }
}

/// Where files can go: every volume with a letter, those on other disks than Windows first.
pub fn targets(s: &Seen) -> Vec<(Drive, bool)> {
    let disks = |id: &str| crate::wipe::disks_of_volume(id.trim_end_matches('\\')).unwrap_or_default();
    let from: Vec<u32> = s.windows.iter().flat_map(|w| disks(&w.volume)).collect();
    let mut out: Vec<(Drive, bool)> = undelete::drives()
        .into_iter()
        .filter(|d| !d.letter.is_empty() && !d.raw && !d.locked && !d.fs.is_empty() && !(in_recovery() && d.system))
        .map(|d| {
            let same = disks(&d.id).iter().any(|n| from.contains(n));
            (d, same)
        })
        .collect();
    out.sort_by_key(|(d, same)| (*same, std::cmp::Reverse(d.free)));
    out
}

/// `tick(file, files, bytes, all bytes)` answers false to stop. The answer says in words what came of it.
pub fn copy(f: &Files, folders: &[usize], letter: &str, tick: &mut dyn FnMut(usize, usize, u64, u64) -> bool) -> Result<String, String> {
    let picked: Vec<&Folder> = folders.iter().filter_map(|i| f.folders.get(*i)).collect();
    if let Some(x) = picked.iter().find(|x| f.parts[x.part].drive.letter.eq_ignore_ascii_case(letter)) {
        return Err(tr!("“{folder}”就在 {drive} 上，请选别的盘。", folder = f.name(x), drive = letter));
    }
    let (mut jobs, mut online, mut locked) = (vec![], 0, 0);
    for (n, part) in f.parts.iter().enumerate() {
        let mut here = vec![];
        for x in picked.iter().filter(|x| x.part == n).flat_map(|x| &x.files).map(|i| &part.all[*i]) {
            match x {
                x if x.locked => locked += 1,
                x if x.online => online += 1,
                x => here.push(x),
            }
        }
        if !here.is_empty() {
            jobs.push((&part.drive, here));
        }
    }
    let total = jobs.iter().map(|j| j.1.len()).sum();
    let need = jobs.iter().flat_map(|j| &j.1).fold(0u64, |n, x| n.saturating_add(x.size));
    let free = util::free_space(letter).map_or(0, |x| x.0);
    if need > free {
        return Err(tr!("{letter} 只剩 {free}，选中的文件有 {need}，放不下。", letter, free = fmt_size(free), need = fmt_size(need)));
    }
    let _awake = util::KeepAwake::new();
    let (mut before, mut bytes, mut out) = (0, 0u64, vec![]);
    for (d, here) in &jobs {
        let name = format!("{} {}", tr!("机灵复制的文件"), d.letter.trim_end_matches(':'));
        let r = undelete::copy_living(&d.id, here, letter, name.trim(), &mut |i, n| {
            bytes += n;
            tick(before + i + 1, total, bytes, need)
        })?;
        before += here.len();
        out.push(if r.stopped { tr!("停下了。已经复制的 {n} 个文件在 {folder}", n = r.saved, folder = r.folder) } else { tr!("复制好了：{n} 个文件，在 {folder}", n = r.saved, folder = r.folder) });
        if r.doubtful > 0 {
            out.push(tr!("其中 {n} 个有读不出来的地方，可能不完整，文件清单里标出来了。", n = r.doubtful));
        }
        if r.failed > 0 {
            out.push(tr!("{n} 个没能复制：{errors}", n = r.failed, errors = r.errors.join(tr!("；").as_str())));
        }
        if r.stopped {
            break;
        }
    }
    if online > 0 {
        out.push(undelete::only_online(online));
    }
    if locked > 0 {
        out.push(tr!("{n} 个文件被 Windows 加密了（EFS），只有原来的账号能打开，没有复制。", n = locked));
    }
    Ok(out.join("\r\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regf::tests::{wide, written};

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("rigwise-rescue-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }

        fn put(&self, name: &str, b: impl AsRef<[u8]>) {
            let p = self.0.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ids(f: &[Finding]) -> Vec<&'static str> {
        f.iter().map(|f| f.id).collect()
    }

    fn dword(n: u32) -> Vec<u8> {
        n.to_le_bytes().to_vec()
    }

    /// 2026-12-20 10:00 UTC
    const THEN: i64 = 1_797_760_800;

    fn windows_time(t: i64) -> u64 {
        ((t + 11_644_473_600) as u64) * 10_000_000
    }

    /// A small dump with two drivers in its list.
    fn small_dump(code: u32, params: [u64; 4]) -> Vec<u8> {
        let mut b = vec![0u8; 0x4000];
        let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        put(0, b"PAGEDU64");
        put(0x38, &code.to_le_bytes());
        params.iter().enumerate().for_each(|(i, p)| put(0x40 + 8 * i, &p.to_le_bytes()));
        put(0xF98, &4u32.to_le_bytes());
        put(0xFA8, &windows_time(THEN).to_le_bytes());
        put(0x2030, &0x3000u32.to_le_bytes());
        put(0x2034, &2u32.to_le_bytes());
        for (i, (name, base)) in [("ntoskrnl.exe", 0xFFFF_F800_1000_0000u64), ("nvlddmkm.sys", 0xFFFF_F800_2000_0000)].into_iter().enumerate() {
            let (e, at) = (0x3000 + i * 0x90, 0x3800 + i * 0x100);
            put(e, &(at as u32).to_le_bytes());
            put(e + 0x38, &base.to_le_bytes());
            put(e + 0x48, &0x10_0000u32.to_le_bytes());
            put(at, &(name.len() as u32).to_le_bytes());
            put(at + 4, &wide(name));
        }
        b
    }

    #[test]
    fn dumps() {
        let c = of_dump(&small_dump(0xD1, [1, 2, 0, 0xFFFF_F800_2000_1234])).unwrap();
        assert_eq!((c.when, c.code, c.module.as_str()), (THEN, 0xD1, "nvlddmkm.sys"));
        // an address outside every driver, and a code whose parameters are none
        assert_eq!(of_dump(&small_dump(0xD1, [1, 2, 0, 0x10])).unwrap().module, "");
        assert_eq!(of_dump(&small_dump(0x124, [0, 0xFFFF_F800_2000_1234, 0, 0])).unwrap().module, "");
        // the same code as small dumps write it
        let c = of_dump(&small_dump(0x1000_007E, [0, 0xFFFF_F800_2000_1234, 0, 0])).unwrap();
        assert_eq!((c.code, c.module.as_str()), (0x7E, "nvlddmkm.sys"));
        assert_eq!(of_dump(&small_dump(0xC000_021A, [0; 4])).unwrap().code, 0xC000_021A);
        // cut off, damaged, empty
        let whole = small_dump(0x50, [0, 0, 0xFFFF_F800_1000_0010, 0]);
        assert_eq!(of_dump(&whole).unwrap().module, "ntoskrnl.exe");
        for n in (0..whole.len()).step_by(37) {
            let _ = of_dump(&whole[..n]);
        }
        let mut wild = whole.clone();
        wild[0x2030..0x2038].fill(0xFF);
        assert_eq!(of_dump(&wild).unwrap().module, "");
        assert!(of_dump(&[0; 0x4000]).is_none() && of_dump(b"").is_none());
    }

    /// The three blue screens of the 7700X, and what isn't like them.
    #[test]
    fn blue_screens_of_different_kinds() {
        const DAY: i64 = 86400;
        let c = |days: i64, code: u64| Crash { when: THEN + days * DAY, code, module: "Ntfs.sys".into(), windows_own: true, ..Default::default() };
        let on = |crashes: Vec<Crash>| of_crashes(&Installed { last: Some(THEN + 20 * DAY), crashes: Some(crashes), ..Default::default() });
        let all = [c(15, 0x7E), c(14, 0x4E), c(12, 0x7E)];
        assert_eq!(mixed(&all, 14 * DAY), Some((3, 2)));
        let f = on(all.to_vec());
        assert!(f[0].title.contains("0x7E SYSTEM_THREAD") && f[0].steps[0].contains("XMP") && f[0].detail.contains("Ntfs.sys"), "{f:?}");
        // the same code each time, only two of them, the third long ago, or the graphics card's
        assert_eq!(mixed(&[c(15, 0x7E), c(14, 0x7E), c(12, 0x7E)], 14 * DAY), None);
        assert_eq!(mixed(&[c(15, 0x7E), c(14, 0x4E)], 14 * DAY), None);
        assert_eq!(mixed(&[c(15, 0x7E), c(14, 0x4E), c(0, 0x1A)], 14 * DAY), None);
        assert_eq!(mixed(&[c(15, 0x116), c(14, 0x119), c(12, 0x7E)], 14 * DAY), None);
        assert_eq!(mixed(&[], 14 * DAY), None);
        // a file of Windows' and names that are none
        let windows = PathBuf::from(util::windir());
        assert!(windows_own(&windows, "ntoskrnl.exe") && windows_own(&windows, "Ntfs.sys"));
        assert!(!windows_own(&windows, "not-there.sys") && !windows_own(&windows, "") && !windows_own(&windows, r"..\System32\ntoskrnl.exe"));
    }

    #[test]
    fn what_startup_repair_said() {
        // built like the logs people post; this PC has none (13900KS, 2026-12-31)
        let log = "Startup Repair diagnosis and repair log\r\n---------------------------\r\nLast successful boot time: \u{200e}12/\u{200e}20/\u{200e}2026 (GMT)\r\nNumber of repair attempts: 1\r\n\r\nSession details\r\n---------------------------\r\nSystem Disk = \\Device\\Harddisk0\r\n\r\nRoot cause found: \r\n---------------------------\r\nBoot critical file c:\\windows\\system32\\drivers\\x.sys is corrupt.\r\n\r\nRepair action: File repair\r\nResult: Failed. Error code =  0x57\r\nTime taken = 1 ms\r\n---------------------------\r\n---------------------------\r\n";
        let b: Vec<u8> = log.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        assert_eq!(root_cause(&plain_text(&b)), "Boot critical file c:\\windows\\system32\\drivers\\x.sys is corrupt.");
        // no cause found: only tests
        let none = "Session details\n---------------------------\nSystem Disk = x\n\nTest Performed: \n---------------------------\nName: Check for updates\nResult: Completed successfully. Error code =  0x0\nTime taken = 0 ms\n\n---------------------------\n---------------------------\n";
        assert_eq!((root_cause(none), root_cause("")), (String::new(), String::new()));
    }

    #[test]
    fn values_of_an_inf() {
        let inf = "; a comment\r\n[Version]\r\nSignature = \"$WINDOWS NT$\"\r\nClass=Display ; graphics\r\nProvider=%Maker%\r\nDriverVer = 12/01/2026, 32.0.15.6094\r\n[Strings]\r\nMaker = \"NVIDIA; Corp\"\r\n";
        assert_eq!((inf_value(inf, "Provider"), inf_value(inf, "class"), inf_value(inf, "DriverVer")), ("NVIDIA; Corp".into(), "Display".into(), "12/01/2026, 32.0.15.6094".into()));
        assert_eq!((inf_value(inf, "Nothing"), inf_value("", "Class")), (String::new(), String::new()));
    }

    #[test]
    fn where_a_driver_lies() {
        let w = Path::new(r"X:\Windows");
        let at = |image: Option<&str>| driver_file(w, "disk", image).map(|p| p.to_string_lossy().into_owned());
        assert_eq!(at(None).as_deref(), Some(r"X:\Windows\System32\drivers\disk.sys"));
        assert_eq!(at(Some(r"System32\drivers\disk.sys")).as_deref(), Some(r"X:\Windows\System32\drivers\disk.sys"));
        assert_eq!(at(Some(r"\SystemRoot\System32\drivers\a.sys")).as_deref(), Some(r"X:\Windows\System32\drivers\a.sys"));
        assert_eq!(at(Some(r"\??\C:\Program Files\b.sys")).as_deref(), Some(r"X:\Program Files\b.sys"));
        assert_eq!(at(Some(r"\Device\x")), None);
    }

    #[test]
    fn key_ids() {
        assert_eq!(first_guid("Volume D: []\n  ID: {01ABCDEF-0123-4567-89AB-0123456789ab}\n").as_deref(), Some("01ABCDEF"));
        assert_eq!(first_guid("{not one} {01ABCDEF-0123-4567-89AB}"), None);
    }

    /// A Windows that has everything wrong with it, and one where nothing is.
    #[test]
    fn a_windows_on_a_disk() {
        let d = Dir::new("whole");
        let config = d.0.join(r"Windows\System32\config");
        std::fs::create_dir_all(&config).unwrap();
        let boot = |start: u32| [("Start", 4, dword(start)), ("Type", 4, dword(1))];
        let here = boot(0);
        let later = boot(3);
        let zone = [("ActiveTimeBias", 4, dword(-480i32 as u32))];
        let class = r"ControlSet002\Control\Class\{4d36e967-e325-11ce-bfc1-08002be10318}";
        let system = |filter: &str, p: &Path| {
            let filters = [("UpperFilters", 7, [wide("PartMgr"), wide(filter), vec![0, 0]].concat())];
            written(p, &[
                ("Select", &[("Current", 4, dword(2))]),
                (r"ControlSet002\Services\disk", &here),
                (r"ControlSet002\Services\partmgr", &here),
                (r"ControlSet002\Services\gone", &later),
                (r"ControlSet002\Control\TimeZoneInformation", &zone),
                (r"ControlSet002\Control\ComputerName\ComputerName", &[("ComputerName", 1, wide("TEST"))]),
                (class, &filters),
            ]);
        };
        system("partmgr", &config.join("SYSTEM"));
        let time = windows_time(THEN);
        let installed = |state: u32| [("CurrentState", 4, dword(state)), ("InstallTimeHigh", 4, dword((time >> 32) as u32)), ("InstallTimeLow", 4, dword(time as u32))];
        let (yes, no) = (installed(0x70), installed(0x40));
        let packages = r"Microsoft\Windows\CurrentVersion\Component Based Servicing\Packages";
        written(&config.join("SOFTWARE"), &[
            (r"Microsoft\Windows NT\CurrentVersion", &[("ProductName", 1, wide("Windows 10 Pro")), ("CurrentBuild", 1, wide("26100")), ("DisplayVersion", 1, wide("24H2")), ("UBR", 4, dword(7462))]),
            (&format!(r"{packages}\Package_for_RollupFix~31bf3856ad364e35~amd64~~26100.7462.1.9"), &yes),
            (&format!(r"{packages}\Package_for_KB5066128~31bf3856ad364e35~amd64~~10.0.9321.3"), &yes),
            (&format!(r"{packages}\Package_for_KB5000000~31bf3856ad364e35~amd64~~10.0.9321.3"), &no),
        ]);
        for n in ["SAM", "SECURITY", "DEFAULT"] {
            d.put(&format!(r"Windows\System32\config\{n}"), b"regf");
        }
        for n in ["disk", "partmgr"] {
            d.put(&format!(r"Windows\System32\drivers\{n}.sys"), b"MZ");
        }
        d.put(r"Windows\System32\DriverStore\FileRepository\nv_disp.inf_amd64_1234\nv_disp.inf", "[Version]\nProvider=NVIDIA\nClass=Display\nDriverVer=12/01/2026,32.0.15.6094");
        d.put(r"Windows\System32\DriverStore\FileRepository\disk.inf_amd64_1234\disk.inf", "[Version]\nProvider=Microsoft");
        d.put(r"Windows\INF\disk.inf", "");
        let study_it = || {
            let mut w = Installed { root: d.0.clone(), letter: "D:".into(), ..Default::default() };
            let mut unread = vec![];
            let mut f = study(&mut w, &mut unread);
            // no event log here
            assert_eq!(unread.len(), 1, "{unread:?}");
            f.sort_by_key(|f| f.weight);
            (w, f)
        };
        let (w, f) = study_it();
        assert_eq!(ids(&f), [""; 0], "{f:?}");
        assert_eq!((w.name.as_str(), w.computer.as_str(), w.zone), ("Windows 11 Pro 24H2 (26100.7462)", "TEST", Zone(Some(-480))));
        assert_eq!(w.zone.text(THEN), "2026-12-20 18:00");
        let news = w.updates.unwrap();
        assert_eq!(news.len(), 2);
        assert!(news.iter().any(|u| u.1 == "KB5066128") && news.iter().any(|u| u.1.contains("26100.7462")));
        assert_eq!(w.drivers.unwrap().iter().map(|d| d.1.as_str()).collect::<Vec<_>>(), ["NVIDIA Display 32.0.15.6094  nv_disp.inf"]);

        // a filter whose service is gone, a driver file full of nothing, an update cut off, a blue screen
        std::fs::remove_file(config.join("SYSTEM")).unwrap();
        system("oldav", &config.join("SYSTEM"));
        d.put(r"Windows\System32\drivers\disk.sys", vec![0; 5000]);
        d.put(r"Windows\WinSxS\pending.xml", "<x/>");
        d.put(r"Windows\Minidump\1.dmp", small_dump(0x7B, [0; 4]));
        let (w, f) = study_it();
        assert_eq!(w.crashes.unwrap().len(), 1);
        // the crash is older than a fortnight before this test wrote the registry, once the clock is past that
        let old = w.last.unwrap() - THEN > 14 * 86400;
        assert_eq!(ids(&f), if old { vec!["filter", "driver", "pending"] } else { vec!["filter", "driver", "pending", "crash"] });
        assert!(f[0].detail.contains("oldav") && f[1].detail.contains("disk"));

        // the registry itself
        d.put(r"Windows\System32\config\SOFTWARE", vec![0; 9000]);
        d.put(r"Windows\System32\config\SAM", "");
        let (_, f) = study_it();
        assert_eq!(f[0].id, "registry");
        assert!(f[0].detail.contains("SOFTWARE") && f[0].detail.contains("SAM") && !f[0].detail.contains("SECURITY"));
    }

    #[test]
    fn disks_and_volumes() {
        let disk = |health: &str, usb| Disk { size: 1 << 40, health: health.into(), usb, model: "X".into(), ..Default::default() };
        let drive = |f: fn(&mut Drive)| {
            let mut d = Drive { id: r"\\?\Volume{0}\".into(), letter: "D:".into(), fs: "NTFS".into(), ..Default::default() };
            f(&mut d);
            d
        };
        // only the stick is there
        assert_eq!(ids(&about_disks(&[disk("none", true)], &[], true)), ["nodisk"]);
        assert_eq!(ids(&about_disks(&[disk("none", true)], &[], false)), [""; 0]);
        assert_eq!(ids(&about_disks(&[disk("bad", false)], &[drive(|_| ())], true)), ["disk", "nowindows"]);
        // a locked or broken volume may well be where Windows is
        assert_eq!(ids(&about_disks(&[disk("good", false)], &[drive(|d| d.locked = true)], true)), ["locked"]);
        assert_eq!(ids(&about_disks(&[disk("good", false)], &[drive(|d| d.raw = true)], true)), ["raw"]);
        assert_eq!(ids(&about_disks(&[disk("good", false)], &[drive(|d| (d.raw, d.removable) = (true, true))], true)), ["nowindows"]);
        // Linux beside Windows
        assert_eq!(ids(&about_disks(&[disk("good", false)], &[drive(|d| (d.raw, d.letter) = (true, String::new()))], true)), ["nowindows"]);
        assert_eq!(ids(&about_disks(&[disk("good", false)], &[drive(|d| (d.raw, d.letter, d.was) = (true, String::new(), "NTFS".into()))], true)), ["raw"]);
    }

    #[test]
    fn events_of_a_log() {
        let e = |from: &str, id: u32, data: &str| format!("<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='{from}'/><EventID>{id}</EventID><Level>1</Level><TimeCreated SystemTime='2026-12-20T10:00:00.1234567Z'/></System><EventData>{data}</EventData></Event>");
        let xml = [e("disk", 7, r"<Data>\Device\Harddisk0\DR0</Data>"), e("disk", 51, r"<Data>\Device\Harddisk7\DR20</Data>"), e("Ntfs", 55, ""), e("Microsoft-Windows-Kernel-Power", 41, "<Data Name='BugcheckCode'>0</Data>")].concat();
        let f = of_events(&xml, &Zone(Some(480)));
        assert_eq!(ids(&f), ["storage", "restarts"]);
        assert!(f[0].title.contains('2') && f[0].detail.contains("2026-12-20 02:00"), "{f:?}");
        assert_eq!(of_events("", &Zone(None)), []);
    }

    #[test]
    fn folders_of_the_users() {
        let f = |folder: &str, name: &str| Lost { folder: folder.into(), name: name.into(), size: 10, alive: true, ..Default::default() };
        let all = [
            f(r"Users\me\Desktop", "a"),
            f(r"Users\me\Desktop\deep\er", "b"),
            f(r"Users\me\OneDrive\Desktop", "c"),
            f(r"Users\me\OneDrive", "d"),
            f(r"Users\me\AppData\Local", "e"),
            f(r"Users\me", "NTUSER.DAT"),
            f(r"Users\me", "notes.txt"),
            f(r"Users\Default\Desktop", "g"),
            f("Users", "desktop.ini"),
            f(r"Windows\System32", "h"),
            f(r"$RECYCLE.BIN\S-1-5", "i"),
            f("", "pagefile.sys"),
            f("", "list.txt"),
            f(r"Photos\2025", "j"),
        ];
        let all: Vec<Lost> = all.into_iter().filter(wanted_file).collect();
        let got: Vec<_> = by_folder(&all, 0).iter().map(|x| (x.user.clone(), x.path.clone(), x.files.len(), x.size)).collect();
        let of = |user: &str, path: &str, n: usize| (user.to_string(), path.to_string(), n, 10 * n as u64);
        assert_eq!(got, [of("me", "", 1), of("me", "Desktop", 2), of("me", "OneDrive", 1), of("me", r"OneDrive\Desktop", 1), of("", "", 1), of("", "Photos", 1)]);
    }

    #[test]
    fn the_text_has_every_part() {
        let mut s = Seen { disks: vec![Disk { model: "A disk".into(), size: 1 << 40, size_text: "1 TB".into(), health_text: "good".into(), ..Default::default() }], ..Default::default() };
        s.findings.push(finding("x", Weight::Bad, "Title".into(), "Detail".into(), &["Step".into()]));
        s.windows.push(Installed { letter: "D:".into(), name: "Windows 11".into(), updates: Some(vec![(THEN, "KB1".into())]), ..Default::default() });
        s.unread.push("Log".into());
        let t = text(&s);
        for part in ["Title", "Detail", "→ Step", "A disk", "1 TB", "D:", "Windows 11", "2026-12-20 10:00 UTC", "KB1", "Log"] {
            assert!(t.contains(part), "{part}: {t}");
        }
    }

    /// What the rescue mode says about this PC. It names the PC: for the screen only.
    #[test]
    #[ignore]
    fn live_rescue() {
        let s = look(&mut |t| println!("{t}"));
        println!("{}", text(&s));
        let t = std::time::Instant::now();
        let f = files(&s, &mut |_, _, _| true);
        for p in &f.parts {
            println!("{}: {} files, {} only online", p.drive.letter, p.all.len(), p.all.iter().filter(|x| x.online).count());
        }
        println!("{} folders, unread {:?}, {:?}", f.folders.len(), f.unread, t.elapsed());
        // the drivers of the running Windows against its own registry, saved to a file before
        if let Some(h) = std::env::var_os("RIGWISE_HIVE").and_then(|p| Hive::open(Path::new(&p)).ok()) {
            println!("boot drivers: {:?}", boot_drivers(Path::new(&util::windir()), &h.key("ControlSet001").unwrap()));
        }
    }

    /// Copies every folder of the Windows on `RIGWISE_RESCUE_FROM` ("G:") to `RIGWISE_RESCUE_TO` ("H:"). For virtual disks.
    #[test]
    #[ignore]
    fn live_rescue_copy() {
        let (Ok(from), Ok(to)) = (std::env::var("RIGWISE_RESCUE_FROM"), std::env::var("RIGWISE_RESCUE_TO")) else { return };
        let d = undelete::drives().into_iter().find(|d| d.letter == from).expect("no such drive");
        let windows = vec![Installed { volume: d.id.clone(), ..Default::default() }];
        let f = files(&Seen { drives: vec![d], windows, ..Default::default() }, &mut |_, _, _| true);
        for x in &f.folders {
            println!("{}: {} files, {}", f.name(x), x.files.len(), fmt_size(x.size));
        }
        let all: Vec<usize> = (0..f.folders.len()).collect();
        println!("{}", copy(&f, &all, &to, &mut |_, _, _, _| true).unwrap());
        assert!(copy(&f, &all, &from, &mut |_, _, _, _| true).is_err());
    }
}
