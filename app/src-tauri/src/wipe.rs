//! 清空整块硬盘 (the disk page): takes every partition off a disk, the EFI, reserved and recovery ones that
//! a Windows leaves beside its big one too, and if asked makes one empty volume of it or has the SSD
//! destroy its data (`erase`). The maintainer's decision, 2026-12-28.
//!
//! It is the one thing in RigWise that can't be taken back, so:
//! - the disk of the running Windows, its boot partition, page file, RigWise itself or one of the user's own
//!   folders is never offered (`in_use`), and when that can't be read nothing is;
//! - a disk is named by everything that tells it from another one (`WipeDisk.key`: device path, size,
//!   serial number, every partition), read again right before the wipe, never by its number, which Windows
//!   hands to another disk when one is unplugged;
//! - no volume may be in use: each is locked first, and none is forced;
//! - a development build wipes virtual disks only (`may_wipe`).
//!
//! Windows does the work through its documented storage classes (MSFT_Disk.Clear and so on), which refuse a
//! critical disk themselves; results come as numbers, never as translated text.

use std::collections::HashMap;
use std::fs::File;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::IO::DeviceIoControl;
use wmi::WMIConnection;

use crate::progress::Reporter;
use crate::system::{self, Row};
use crate::util::{self, fmt_size, log};

const NAMESPACE: &str = r"ROOT\Microsoft\Windows\Storage";
const TASK_ITEM: &str = "wipe";

// GPT partition types (Microsoft Learn, PARTITION_INFORMATION_GPT), and Linux's file systems
const EFI: &str = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b";
const RESERVED: &str = "e3c9e316-0b5c-4db8-817d-f92df00215ae";
const RECOVERY: &str = "de94bba4-06d1-4d40-a16a-bfd50179d6ac";
const BASIC: &str = "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7";
const LINUX: &str = "0fc63daf-8483-4772-8e79-3d69d8477de4";
/// a dynamic disk's data and its database: volumes can span several disks
const DYNAMIC: [&str; 2] = ["af9b60a0-1431-4f62-bc68-3311714a69ad", "5808c8aa-7e8f-42e0-85d2-e1e90434cfb3"];
const DYNAMIC_MBR: u64 = 0x42;
const SPACES: &str = "e75caf8f-f680-4cee-afa3-b001e56efc2d";

/// MSFT_Disk.BusType
const ISCSI: u32 = 9;
const VIRTUAL: u32 = 14;
const FILE_BACKED: u32 = 15;
const STORAGE_SPACES: u32 = 16;
const NVME: u32 = 17;
const USB: u32 = 7;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Part {
    /// "efi", "reserved", "recovery", "windows", "data", "linux", "other"
    pub kind: &'static str,
    pub letter: String,
    pub label: String,
    /// "" = Windows can't read it (another system's, or encrypted and locked)
    pub fs: String,
    pub size: u64,
    /// None: not known
    pub used: Option<u64>,
    /// what lies at its top, for the user to recognise the disk: at most `TOP` names
    pub top: Vec<String>,
    /// how many more there are
    pub more: usize,
}

#[derive(Serialize, Clone, Debug)]
pub struct WipeDisk {
    /// names exactly this disk with exactly this content
    pub key: String,
    pub number: u32,
    pub model: String,
    /// the drive inside, when `model` is only the name of a USB enclosure; "" = not known
    pub inside: String,
    pub serial: String,
    pub bus: String,
    /// a stick or a memory card: formatted for cameras and phones too
    pub removable: bool,
    pub size: u64,
    pub parts: Vec<Part>,
    /// why it can't be wiped here, "" = it can
    pub block: String,
    /// programs of this PC that are installed on it
    pub programs: usize,
    /// whether the drive can destroy its data itself: "yes", "not_nvme", "no_command", "old_windows"
    pub thorough: &'static str,
    #[serde(skip)]
    path: String,
    #[serde(skip)]
    object: String,
    #[serde(skip)]
    bus_type: u32,
    #[serde(skip)]
    volumes: Vec<(String, String)>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct Wiped {
    /// everything that was asked for is done
    pub ok: bool,
    /// whole sentences for the page
    pub messages: Vec<String>,
}

const TOP: usize = 8;

fn storage() -> Result<WMIConnection, String> {
    WMIConnection::with_namespace_path(NAMESPACE).map_err(|e| tr!("连接 WMI 失败：{e}", e))
}

fn text(r: &Row, k: &str) -> String {
    system::var_str(r.get(k)).trim().to_string()
}

fn number(r: &Row, k: &str) -> u64 {
    text(r, k).parse().unwrap_or(0)
}

fn yes(r: &Row, k: &str) -> bool {
    text(r, k) == "true"
}

/// "D" -> "D:"; the storage classes give a drive letter as a character (CIM char16), which arrives as text,
/// and a partition without one as the character 0.
fn drive(letter: &str) -> Option<String> {
    letter.chars().next().filter(|c| c.is_ascii_alphabetic()).map(|c| format!("{}:", c.to_ascii_uppercase()))
}

/// "{C12A7328-…}" -> "c12a7328-…"
fn guid(s: &str) -> String {
    s.trim_matches(['{', '}']).to_lowercase()
}

/// A path of a WMI object: no struct of its own is needed for the ones asked only for this.
#[derive(Deserialize)]
#[serde(rename = "MSFT_Disk")]
#[allow(non_snake_case)]
struct DiskPath {
    __Path: String,
    Path: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename = "MSFT_Partition")]
#[allow(non_snake_case)]
struct PartitionPath {
    __Path: String,
    DiskId: Option<String>,
    AccessPaths: Option<Vec<String>>,
    DriveLetter: Option<String>,
    Size: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename = "MSFT_Volume")]
#[allow(non_snake_case)]
struct VolumePath {
    __Path: String,
    Path: Option<String>,
}

// ------------------------------------------------------------------ what may not be wiped

pub(crate) fn open(path: &str, write: bool) -> std::io::Result<File> {
    use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    std::fs::OpenOptions::new().read(true).write(write).share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0).open(path)
}

pub(crate) fn control(f: &File, code: u32, input: &[u8], out_len: usize) -> windows::core::Result<Vec<u8>> {
    let mut out = vec![0u8; out_len];
    let mut got = 0u32;
    unsafe {
        DeviceIoControl(
            HANDLE(f.as_raw_handle()),
            code,
            (!input.is_empty()).then_some(input.as_ptr() as *const _),
            input.len() as u32,
            (out_len > 0).then_some(out.as_mut_ptr() as *mut _),
            out_len as u32,
            Some(&mut got),
            None,
        )
    }?;
    out.truncate(got as usize);
    Ok(out)
}

/// The disks a volume lies on: VOLUME_DISK_EXTENTS, a count, then 24 bytes per extent that begin with
/// the disk's number.
fn extents(b: &[u8]) -> Option<Vec<u32>> {
    let at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
    let n = at(0)? as usize;
    if n == 0 {
        return None;
    }
    (0..n).map(|i| at(8 + i * 24)).collect()
}

/// Opens a volume or disk only to ask about it: access 0 is enough for that, and allowed without admin rights.
pub(crate) fn open_unread(device: &str) -> Option<File> {
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    let path = windows::core::HSTRING::from(device);
    let h = unsafe { CreateFileW(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) }.ok()?;
    Some(unsafe { <File as std::os::windows::io::FromRawHandle>::from_raw_handle(h.0) })
}

pub(crate) fn disks_of_volume(device: &str) -> Option<Vec<u32>> {
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    extents(&control(&open_unread(device)?, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], 8 + 24 * 64).ok()?)
}

/// The disks a file or folder lies on, through whatever folder its volume is mounted at.
fn disks_of(path: &Path) -> Option<Vec<u32>> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{GetVolumeNameForVolumeMountPointW, GetVolumePathNameW};
    let (mut root, mut name) = ([0u16; 1024], [0u16; 64]);
    unsafe {
        GetVolumePathNameW(&HSTRING::from(path.as_os_str()), &mut root).ok()?;
        GetVolumeNameForVolumeMountPointW(windows::core::PCWSTR(root.as_ptr()), &mut name).ok()?;
    }
    let name = String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0)?]);
    disks_of_volume(name.trim_end_matches('\\'))
}

/// Disk number -> why it is needed. An error when the disk of the running Windows or its boot partition
/// can't be told: nothing may be wiped then.
fn in_use() -> Result<HashMap<u32, String>, String> {
    let mut out: HashMap<u32, String> = HashMap::new();
    let mut add = |disks: Vec<u32>, why: String| {
        for d in disks {
            out.entry(d).or_insert_with(|| why.clone());
        }
    };
    let unknown = || tr!("没查到 Windows 装在哪块硬盘上。为了不清错，这次一块也不能清空，请重启电脑后再试。");
    let here = tr!("正在用的 Windows 就在这块硬盘上，不能清空。");
    add(disks_of(Path::new(&format!("{}\\", util::system_drive()))).ok_or_else(unknown)?, here.clone());
    // the partition this Windows was started from can lie on another disk
    let boot = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\Setup")
        .and_then(|k| k.get_value::<String, _>("SystemPartition"))
        .map_err(|_| unknown())?;
    add(disks_of_volume(&format!(r"\\?\GLOBALROOT{boot}")).ok_or_else(unknown)?, tr!("这台电脑要靠这块硬盘上的启动分区开机，不能清空。"));
    let files: Vec<String> = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management")
        .and_then(|k| k.get_value("ExistingPageFiles"))
        .unwrap_or_default();
    for f in files {
        if let Some(d) = disks_of(Path::new(f.trim_start_matches(r"\??\"))) {
            add(d, tr!("Windows 的虚拟内存（页面文件）在这块硬盘上，不能清空。"));
        }
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|p| disks_of(&p)) {
        add(d, tr!("机灵自己就装在这块硬盘上，不能清空。"));
    }
    // a standard user who typed an administrator's password: the account on the desktop has its folders too
    let theirs = crate::elevation::other_desktop(|t| own_folders(Some(t))).unwrap_or_else(|e| {
        log(&format!("wipe: the desktop's account can't be told: {e}"));
        Some(vec![])
    });
    if theirs.as_ref().is_some_and(|l| l.is_empty()) {
        return Err(tr!("没查到登录 Windows 的账户把个人文件夹放在哪块硬盘上。为了不清错，这次一块也不能清空。请重启电脑，或者用管理员账户登录后再试。"));
    }
    for p in own_folders(None).into_iter().chain(theirs.into_iter().flatten()) {
        if let Some(d) = disks_of(&p) {
            add(d, tr!("你的个人文件夹 {path} 在这块硬盘上，不能清空。", path = p.display()));
        }
    }
    Ok(out)
}

/// The user's profile and the folders that can be moved to another disk, and where programs live; of the
/// account RigWise runs as, or of the one `token` belongs to.
fn own_folders(token: Option<HANDLE>) -> Vec<std::path::PathBuf> {
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_ProgramData, FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86, FOLDERID_Videos, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
    };
    [
        FOLDERID_Profile, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures, FOLDERID_Videos, FOLDERID_Music, FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86, FOLDERID_ProgramData,
    ]
    .iter()
    .filter_map(|id| unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, token).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s.map(Into::into)
    })
    .collect()
}

/// Asked before a disk is wiped: a development build only ever wipes a virtual disk, so that no test can
/// take the content of a real one, on this PC or another, unless RIGWISE_ALLOW_WIPE=1 is set for a test the
/// owner agreed to.
fn may_wipe(bus: u32) -> Result<(), String> {
    wipe_rule(cfg!(debug_assertions), std::env::var("RIGWISE_ALLOW_WIPE").is_ok_and(|v| v == "1"), bus)
}

fn wipe_rule(development: bool, allowed: bool, bus: u32) -> Result<(), String> {
    if development && !allowed && !matches!(bus, VIRTUAL | FILE_BACKED) {
        return Err("Development build: this would wipe a real disk, so nothing was done.".into());
    }
    Ok(())
}

// ------------------------------------------------------------------ the list

fn bus_name(bus: u32) -> String {
    match bus {
        3 => "ATA".into(),
        7 => "USB".into(),
        8 => "RAID".into(),
        10 => "SAS".into(),
        11 => "SATA".into(),
        12 | 13 => "SD".into(),
        VIRTUAL | FILE_BACKED => tr!("虚拟硬盘"),
        NVME => "NVMe".into(),
        _ => String::new(),
    }
}

/// Names at the top of a volume that tell nothing about whose it is.
fn telling(name: &str) -> bool {
    let n = name.to_lowercase();
    !(n.starts_with('$') || n == "system volume information" || n == "recovery" || n == "msocache" || n == "config.msi" || n == "documents and settings" || n == "perflogs")
        && ![".sys", ".tmp", ".log"].iter().any(|x| n.ends_with(x))
}

/// (the first names, how many more there are), folders first.
fn top_names(mut all: Vec<(bool, String)>) -> (Vec<String>, usize) {
    all.retain(|(_, n)| telling(n));
    all.sort_by_key(|(dir, n)| (!dir, n.to_lowercase()));
    let more = all.len().saturating_sub(TOP);
    (all.into_iter().take(TOP).map(|x| x.1).collect(), more)
}

fn look_into(root: &str) -> (bool, Vec<String>, usize) {
    let all = std::fs::read_dir(root).map(|d| d.flatten().map(|e| (e.file_type().is_ok_and(|t| t.is_dir()), e.file_name().to_string_lossy().into_owned())).collect()).unwrap_or_default();
    let (top, more) = top_names(all);
    (Path::new(root).join(r"Windows\System32\config\SYSTEM").is_file(), top, more)
}

/// Whether the drive itself can destroy what it holds, from its identify data (NVM Express base
/// specification: SANICAP, bytes 328–331, bit 0 crypto erase, bit 1 block erase).
fn sanitize_method(identify: &[u8]) -> Option<u32> {
    match identify.get(328).copied()? {
        c if c & 1 != 0 => Some(2), // StorageSanitizeMethodCryptoErase
        c if c & 2 != 0 => Some(1), // StorageSanitizeMethodBlockErase
        _ => None,
    }
}

/// Whether another disk is part of the same NVMe drive: a drive destroys the data of all its parts at once.
fn shares_a_drive(disk: u32, all: &[u32]) -> bool {
    let serial = |n: u32| crate::disk::nvme_identify(n as i64).map(|x| x.1).filter(|s| !s.is_empty());
    let mine = serial(disk);
    mine.is_none() || all.iter().any(|n| *n != disk && serial(*n) == mine)
}

fn thorough(bus: u32, disk: u32, all: &[u32]) -> &'static str {
    if bus != NVME {
        "not_nvme"
    } else if crate::disk::windows_build() < 20348 {
        "old_windows"
    } else if crate::disk::nvme_data(disk as i64, 1, 1, 4096).as_deref().and_then(sanitize_method).is_none() || shares_a_drive(disk, all) {
        "no_command"
    } else {
        "yes"
    }
}

/// Everything about the disks as Windows' storage classes tell it.
struct Told {
    disks: Vec<Row>,
    parts: Vec<Row>,
    volumes: Vec<Row>,
    objects: Vec<DiskPath>,
}

fn ask(w: &WMIConnection) -> Result<Told, String> {
    let q = |c: &str| system::wmi_query(w, &format!("SELECT * FROM {c}")).map_err(|e| tr!("Windows 这次没给出硬盘列表：{e}", e));
    Ok(Told {
        disks: q("MSFT_Disk")?,
        parts: q("MSFT_Partition")?,
        volumes: q("MSFT_Volume")?,
        objects: w.query::<DiskPath>().map_err(|e| tr!("Windows 这次没给出硬盘列表：{e}", e))?,
    })
}

/// Why a disk is refused for what it is, not for what lies on it.
fn refused(d: &Row, parts: &[&Row]) -> Option<String> {
    let shared = |p: &&Row| number(p, "MbrType") == DYNAMIC_MBR || [SPACES, DYNAMIC[0], DYNAMIC[1]].contains(&guid(&text(p, "GptType")).as_str());
    let bus = number(d, "BusType") as u32;
    Some(if yes(d, "IsBoot") || yes(d, "IsSystem") || yes(d, "BootFromDisk") {
        tr!("正在用的 Windows 就在这块硬盘上，不能清空。")
    } else if yes(d, "IsOffline") {
        tr!("Windows 没有启用这块硬盘（脱机），看不到里面有什么。请先在 Windows 的“磁盘管理”里把它联机，再重新查看。")
    } else if yes(d, "IsReadOnly") {
        tr!("这块硬盘有写保护，清不了。存储卡请看看卡或卡套侧面的锁定开关。")
    } else if yes(d, "IsClustered") || matches!(bus, ISCSI | STORAGE_SPACES) || parts.iter().any(shared) {
        tr!("它是存储空间、动态磁盘或网络硬盘的一部分，可能和别的硬盘连在一起，机灵不清空这种盘。")
    } else {
        return None;
    })
}

/// The name with the maker's in it, as the disk page has it too; `Model` alone is only the product's on a stick.
fn name_of(d: &Row) -> String {
    Some(text(d, "FriendlyName")).filter(|m| !m.trim().is_empty()).unwrap_or_else(|| text(d, "Model"))
}

fn key_of(d: &Row, parts: &[&Row]) -> String {
    let mut k: Vec<String> = ["Path", "UniqueId", "SerialNumber", "Size", "PartitionStyle", "Guid", "Signature"].iter().map(|x| text(d, x)).collect();
    k.extend(parts.iter().map(|p| format!("{}+{}:{}{}", text(p, "Offset"), text(p, "Size"), guid(&text(p, "GptType")), text(p, "MbrType"))));
    k.join("|")
}

/// The number a file system got when it was made. A card reader shows its own path and serial number for
/// whatever card is in it, so two cards of one size formatted alike differ in nothing else.
pub(crate) fn made_as(volume: &str) -> String {
    use windows::Win32::Storage::FileSystem::GetVolumeInformationW;
    let mut n = 0u32;
    let ok = !volume.is_empty() && unsafe { GetVolumeInformationW(&windows::core::HSTRING::from(volume), None, Some(&mut n), None, None, None) }.is_ok();
    if ok { format!("{n:08x}") } else { String::new() }
}

fn part_kind(gpt: &str, mbr: u64, windows: bool) -> &'static str {
    match (gpt, mbr) {
        _ if windows => "windows",
        (EFI, _) | ("", 0xEF) => "efi",
        (RESERVED, _) => "reserved",
        (RECOVERY, _) | ("", 0x27) => "recovery",
        (LINUX, _) | ("", 0x82 | 0x83 | 0x8E) => "linux",
        (BASIC, _) | ("", 0x01 | 0x04 | 0x06 | 0x07 | 0x0B | 0x0C | 0x0E) => "data",
        _ => "other",
    }
}

fn build(t: &Told, used: &HashMap<u32, String>, dirs: &[String]) -> Vec<WipeDisk> {
    let mut out = vec![];
    let all: Vec<u32> = t.disks.iter().map(|d| number(d, "Number") as u32).collect();
    for d in &t.disks {
        let (path, size, number_, bus) = (text(d, "Path"), number(d, "Size"), number(d, "Number") as u32, number(d, "BusType") as u32);
        let Some(object) = t.objects.iter().find(|o| !path.is_empty() && o.Path.as_deref() == Some(path.as_str())) else { continue };
        if size == 0 {
            continue; // an empty card slot
        }
        let mut rows: Vec<&Row> = t.parts.iter().filter(|p| number(p, "DiskNumber") as u32 == number_).collect();
        rows.sort_by_key(|p| number(p, "Offset"));
        let types: Vec<String> = rows.iter().map(|p| guid(&text(p, "GptType"))).collect();
        let block = used.get(&number_).cloned().or_else(|| refused(d, &rows)).unwrap_or_default();
        let (mut parts, mut volumes) = (vec![], vec![]);
        for (p, gpt) in rows.iter().zip(&types) {
            let letter = drive(&text(p, "DriveLetter")).unwrap_or_default();
            let volume = system::var_list(p.get("AccessPaths")).into_iter().find(|a| a.starts_with(r"\\?\Volume{")).unwrap_or_default();
            let v = t.volumes.iter().find(|v| !volume.is_empty() && text(v, "Path") == volume);
            let hidden = matches!(gpt.as_str(), EFI | RESERVED | RECOVERY);
            let fs = v.map(|v| text(v, "FileSystem")).unwrap_or_default();
            // nothing is looked into on a disk that isn't offered anyway
            let (windows, top, more) = if hidden || fs.is_empty() || !block.is_empty() { (false, vec![], 0) } else { look_into(&volume) };
            parts.push(Part {
                kind: part_kind(gpt, number(p, "MbrType"), windows),
                label: v.map(|v| text(v, "FileSystemLabel")).unwrap_or_default(),
                used: v.filter(|_| !fs.is_empty()).map(|v| number(v, "Size").saturating_sub(number(v, "SizeRemaining"))),
                size: number(p, "Size"),
                letter: letter.clone(),
                fs,
                top,
                more,
            });
            if !volume.is_empty() {
                volumes.push((volume, letter));
            }
        }
        let made: Vec<String> = volumes.iter().map(|(v, _)| made_as(v)).collect();
        let programs = dirs.iter().filter(|p| parts.iter().any(|x| !x.letter.is_empty() && p.len() > 3 && p.get(..2).is_some_and(|l| l.eq_ignore_ascii_case(&x.letter)))).count();
        out.push(WipeDisk {
            key: format!("{}|{}", key_of(d, &rows), made.join(",")),
            number: number_,
            // with the maker's name, as the disk page calls it: a stick's "Model" may be only "ProductCode"
            model: name_of(d),
            inside: String::new(),
            serial: text(d, "SerialNumber"),
            bus: bus_name(bus),
            removable: matches!(bus, 12 | 13) || crate::disk::removable_media(number_ as i64),
            size,
            parts,
            thorough: if block.is_empty() { thorough(bus, number_, &all) } else { "not_nvme" },
            block,
            programs,
            path,
            object: object.__Path.clone(),
            bus_type: bus,
            volumes,
        });
    }
    out.sort_by_key(|d| (!d.block.is_empty(), d.number));
    out
}

/// The manifest of every game in Steam's libraries, whichever drives they are on. None when Steam's list of
/// them can't be read. Only folders on a drive letter: the list is a file any program may have written.
fn steam_games(steam: &Path) -> Option<Vec<String>> {
    let list = std::fs::read_to_string(steam.join(r"steamapps\libraryfolders.vdf")).ok()?;
    let libraries = list.lines().filter_map(|l| l.trim().strip_prefix("\"path\"")?.trim().strip_prefix('"')?.strip_suffix('"').map(|p| p.replace(r"\\", r"\")));
    let mut games = vec![];
    for library in libraries.filter(|l| drive(l).is_some() && l.get(1..3) == Some(r":\")) {
        for file in std::fs::read_dir(Path::new(&library).join("steamapps")).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().to_lowercase();
            // 228980 is what games share ("Steamworks Common Redistributables"), no game
            if name.strip_prefix("appmanifest_").and_then(|n| n.strip_suffix(".acf")).is_some_and(|id| id != "228980") {
                games.push(file.path().to_string_lossy().into_owned());
            }
        }
    }
    Some(games)
}

/// Where this PC's programs live. Steam's uninstall entries name a folder in Steam's own library for a game
/// that is in another one (7945HX, 2026-12-30: 29 games on A:, all counted for C:), so its games come from
/// its libraries.
fn program_places(apps: Vec<crate::apps::InstalledApp>) -> Vec<String> {
    let games = apps.iter().find(|a| a.key_name.eq_ignore_ascii_case("Steam")).and_then(|s| steam_games(Path::new(&s.dir)));
    let entries = apps.into_iter().filter(|a| games.is_none() || !crate::apps::steam_managed(a)).map(|a| a.dir);
    let mut all: Vec<String> = entries.collect();
    all.extend(games.into_iter().flatten());
    all
}

/// Every disk with what is on it, the ones that can be wiped first. Changes nothing.
pub fn scan() -> Result<Vec<WipeDisk>, String> {
    let used = in_use()?;
    Ok(build(&ask(&storage()?)?, &used, &program_places(crate::apps::installed_apps())))
}

/// Two enclosures of one kind look the same in the list, so the drive inside says what it is.
fn look_inside(d: &mut WipeDisk) {
    if d.block.is_empty() && !d.removable && d.bus_type == USB {
        d.inside = crate::disk::inside_enclosure(d.number);
    }
}

/// `scan` for the page, with the drives inside USB enclosures by their own names.
pub fn list() -> Result<Vec<WipeDisk>, String> {
    let mut all = scan()?;
    all.iter_mut().for_each(look_inside);
    Ok(all)
}

// ------------------------------------------------------------------ the wipe

/// What a method of the storage classes answered, as far as the user can do something about it.
fn told(code: u32) -> String {
    match code {
        6 => tr!("有程序正在用这块硬盘。关掉用着它的程序和文件窗口，再试一次。"),
        40001 => tr!("Windows 拒绝了访问。"),
        41002 => tr!("这块硬盘有写保护，清不了。存储卡请看看卡或卡套侧面的锁定开关。"),
        41009 => tr!("Windows 说自己正需要这块硬盘，不让清空。"),
        41015 => tr!("读卡器里没有卡。"),
        _ => tr!("Windows 返回错误 {code}。", code),
    }
}

/// What a method answers. Only the code is asked for: CreatePartition and Format also hand over the new object,
/// and every failure an MSFT_StorageExtendedStatus, which `Row` can't hold.
#[derive(Deserialize)]
#[allow(non_snake_case)]
struct Answer {
    ReturnValue: Option<u32>,
}

fn call<C: serde::de::DeserializeOwned>(w: &WMIConnection, object: &str, method: &str, input: impl Serialize) -> Result<(), String> {
    let out: Answer = w.exec_instance_method::<C, Answer>(object, method, input).map_err(|e| {
        log(&format!("  {method}: {e}"));
        tr!("Windows 返回错误 {code}。", code = e)
    })?;
    if out.ReturnValue == Some(0) {
        return Ok(());
    }
    log(&format!("  {method}: return value {:?}", out.ReturnValue));
    Err(told(out.ReturnValue.unwrap_or(1)))
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct Clear {
    RemoveData: bool,
    RemoveOEM: bool,
}

/// The only place that takes partitions off a disk.
/// How the disk is partitioned now: 0 = no partition table, as a new drive comes, 1 = MBR, 2 = GPT.
fn style(w: &WMIConnection, d: &WipeDisk) -> Result<Option<u16>, String> {
    Ok(ask(w)?.disks.iter().find(|r| text(r, "Path") == d.path).and_then(|r| text(r, "PartitionStyle").parse().ok()))
}

fn clear(w: &WMIConnection, d: &WipeDisk) -> Result<(), String> {
    may_wipe(d.bus_type)?;
    // Windows doesn't clear a disk without a partition table (41000), and what its first sectors hold would stay
    if style(w, d)? == Some(0) {
        call::<DiskPath>(w, &d.object, "Initialize", Initialize { PartitionStyle: layout(d.removable, d.size).0 })?;
    }
    call::<DiskPath>(w, &d.object, "Clear", Clear { RemoveData: true, RemoveOEM: true })
}

/// Writes an empty partition table. A stick or card that has none (its file system begins at the first byte, or
/// nothing is on it) is one partition from the first byte to the last for Windows: `Clear` empties it and
/// leaves that as it was, and no partition can be made beside it (16 GB stick, 13900KS, 2026-12-30).
fn new_table(d: &WipeDisk) -> Result<(), String> {
    use windows::Win32::System::Ioctl::{IOCTL_DISK_CREATE_DISK, IOCTL_DISK_UPDATE_PROPERTIES};
    may_wipe(d.bus_type)?;
    let id = unsafe { windows::Win32::System::Com::CoCreateGuid() }.map_err(|e| e.message())?.to_u128().to_le_bytes();
    // CREATE_DISK: MBR (0) and its signature, or GPT (1), the disk's GUID and room for 128 partitions
    let mut input = [0u8; 24];
    if layout(d.removable, d.size).0 == 1 {
        input[4..8].copy_from_slice(&id[..4]);
    } else {
        input[0] = 1;
        input[4..20].copy_from_slice(&id);
        input[20] = 128;
    }
    let f = open(&d.path, true).map_err(|e| e.to_string())?;
    control(&f, IOCTL_DISK_CREATE_DISK, &input, 0).map_err(|e| e.message())?;
    let _ = control(&f, IOCTL_DISK_UPDATE_PROPERTIES, &[], 0);
    Ok(())
}

/// Locks every volume of the disk, which Windows refuses while a file on it is open, then dismounts it.
/// The locks are held until all of them are had, so that nothing is dismounted when one is in use.
fn release_volumes(d: &WipeDisk) -> Result<(), String> {
    use windows::Win32::System::Ioctl::{FSCTL_DISMOUNT_VOLUME, FSCTL_LOCK_VOLUME};
    let mut held = vec![];
    for (volume, letter) in &d.volumes {
        let f = open(volume.trim_end_matches('\\'), true).map_err(|e| tr!("打不开这块硬盘上的分区：{e}", e))?;
        let until = Instant::now() + Duration::from_secs(8);
        while let Err(e) = control(&f, FSCTL_LOCK_VOLUME, &[], 0) {
            if Instant::now() > until {
                log(&format!("  {volume} {letter} can't be locked: {e}"));
                return Err(if letter.is_empty() { told(6) } else { tr!("有程序正在用 {letter} 里的文件。关掉用着它的程序和文件窗口，再试一次。", letter) });
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        held.push(f);
    }
    for f in &held {
        let _ = control(f, FSCTL_DISMOUNT_VOLUME, &[], 0);
    }
    Ok(())
}

/// The start of the disk, where its partition table is, read from the disk itself.
fn head(d: &WipeDisk) -> Option<Vec<u8>> {
    let mut b = vec![0u8; 64 << 10];
    (open(&d.path, false).ok()?.seek_read(&mut b, 0).ok()? == b.len()).then_some(b)
}

/// The partition table is what it was: the disk took the command and stored nothing. Worn-out memory cards
/// do that without any error, and Windows goes by what it sent them.
fn kept(before: Option<&[u8]>, after: Option<&[u8]>) -> bool {
    before.is_some_and(|b| b.iter().any(|x| *x != 0)) && before == after
}

/// The place of the partition table (up to 17 KB; a card's first partition can begin at 32 KB) isn't what it
/// was, and both times it could be read.
fn changed_table(before: Option<&[u8]>, after: Option<&[u8]>) -> bool {
    let table = |b: &[u8]| b.get(..17 << 10).map(<[u8]>::to_vec);
    matches!((before.and_then(table), after.and_then(table)), (Some(a), Some(b)) if a != b)
}

const SAMPLES: u64 = 256;
const SAMPLE: usize = 4096;

/// Fewer places than this prove nothing about a whole drive.
const ENOUGH: usize = 8;

/// Places spread over the disk with what they hold, only those that hold something: after the drive has
/// destroyed its data none may read the same. Read after `clear`, which changes the start of the disk itself.
fn samples(f: &File, size: u64) -> Vec<(u64, Vec<u8>)> {
    let step = size / SAMPLES / SAMPLE as u64 * SAMPLE as u64;
    (0..SAMPLES)
        .map(|i| i * step)
        .filter_map(|at| {
            let mut b = vec![0u8; SAMPLE];
            (f.seek_read(&mut b, at).ok()? == SAMPLE && b.iter().any(|x| *x != b[0])).then_some((at, b))
        })
        .collect()
}

/// How many of the samples still read the same; None when the disk can't be read.
fn left(f: &File, before: &[(u64, Vec<u8>)]) -> Option<usize> {
    let mut same = 0;
    for (at, old) in before {
        let mut b = vec![0u8; SAMPLE];
        if f.seek_read(&mut b, *at).ok()? != SAMPLE {
            return None;
        }
        same += (b == *old) as usize;
    }
    Some(same)
}

/// The drive's own word on its last sanitize (log page 81h, bytes 2–3, bits 0–2).
#[derive(Debug, PartialEq, Clone, Copy)]
enum Sanitize {
    Done,
    Running,
    Failed,
    Unknown,
}

fn sanitize_state(log_page: Option<&[u8]>) -> Sanitize {
    match log_page.and_then(|b| b.get(2)).map(|x| x & 7) {
        Some(1 | 4) => Sanitize::Done,
        Some(2) => Sanitize::Running,
        Some(3) => Sanitize::Failed,
        _ => Sanitize::Unknown,
    }
}

/// What the drive's word and the samples together mean `secs` after the command; None: not decided yet.
/// `same`: how many of the `total` samples still read as before, None when they can't be read. For the first
/// two minutes nothing bad is concluded: the drive's log may still tell of an earlier sanitize.
fn verdict(state: Sanitize, same: Option<usize>, total: usize, secs: u64) -> Option<Result<String, String>> {
    let late = secs > 120;
    Some(match (state, same) {
        // with little to compare, a log that still tells of an earlier sanitize would pass for this one
        _ if total < ENOUGH && !late => return None,
        (Sanitize::Done, _) if total == 0 => Ok(tr!("硬盘报告数据已经销毁。清空前抽查的位置没有读到内容，所以没法对照。")),
        (Sanitize::Done, Some(0)) => Ok(tr!("硬盘报告数据已经销毁；抽查了 {n} 处原来有内容的地方，都读不出原来的内容了。", n = total)),
        (Sanitize::Done, Some(n)) if late => Err(tr!("硬盘报告已经擦除，但抽查的 {total} 处里还有 {n} 处能读出原来的内容。", total, n)),
        (Sanitize::Done, None) if late => Ok(tr!("硬盘报告数据已经销毁。现在读不出它上面的内容，所以没法对照。")),
        (Sanitize::Failed, _) if late => Err(tr!("硬盘报告擦除失败。")),
        (Sanitize::Unknown, Some(0)) if late && total >= ENOUGH => Ok(tr!("硬盘接受了擦除命令，但没有报告结果；抽查了 {n} 处原来有内容的地方，都读不出原来的内容了。", n = total)),
        (Sanitize::Unknown, _) if late => Err(tr!("硬盘接受了擦除命令，但没有报告结果，没法确认数据已经销毁。")),
        _ if secs > 1800 => Err(tr!("等了 30 分钟，硬盘还没有报告擦除完成。")),
        _ => return None,
    })
}

/// Has the drive destroy its data (NVMe sanitize through Windows' documented IOCTL, which in a running
/// Windows takes data disks only), then checks: the drive must say it is done and no sample may be left.
/// Microsoft gives no guarantee for what a drive does, so neither does the result.
fn erase(d: &WipeDisk, before: &[(u64, Vec<u8>)], rep: &Reporter) -> Result<String, String> {
    use windows::Win32::System::Ioctl::IOCTL_STORAGE_REINITIALIZE_MEDIA;
    may_wipe(d.bus_type)?;
    let method = crate::disk::nvme_data(d.number as i64, 1, 1, 4096).as_deref().and_then(sanitize_method).ok_or_else(|| tr!("这块硬盘没说自己支持彻底擦除。"))?;
    let f = open(&d.path, true).map_err(|e| tr!("打不开这块硬盘：{e}", e))?;
    // STORAGE_REINITIALIZE_MEDIA: version, size, seconds, then the method in the lowest four bits
    let input: Vec<u8> = [16u32, 16, 600, method].iter().flat_map(|x| x.to_le_bytes()).collect();
    let sent = control(&f, IOCTL_STORAGE_REINITIALIZE_MEDIA, &input, 0);
    log(&format!("  sanitize method {method}: {sent:?}"));
    sent.map_err(|e| tr!("硬盘没有接受擦除命令：{e}", e = e.message()))?;
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let state = sanitize_state(crate::disk::nvme_data(d.number as i64, 2, 0x81, 512).as_deref());
        if let Some(v) = verdict(state, left(&f, before), before.len(), start.elapsed().as_secs()) {
            return v;
        }
        rep.progress(TASK_ITEM, "run", &tr!("硬盘正在销毁数据，请不要关机或拔掉它…"), None);
    }
}

#[derive(Serialize)]
#[allow(non_snake_case)]
struct Initialize {
    PartitionStyle: u16,
}
#[derive(Serialize)]
#[allow(non_snake_case)]
struct CreatePartition {
    UseMaximumSize: bool,
    AssignDriveLetter: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    MbrType: Option<u16>,
}
#[derive(Serialize)]
#[allow(non_snake_case)]
struct Format {
    FileSystem: String,
    Full: bool,
}
#[derive(Serialize)]
#[allow(non_snake_case)]
struct AddAccessPath {
    #[serde(skip_serializing_if = "Option::is_none")]
    AccessPath: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    AssignDriveLetter: Option<bool>,
}

/// The volumes that need their old letter back: they are still there, have none now, and nothing else has taken
/// the letter.
fn without_letter<'a>(before: &'a [(String, String)], now: &dyn Fn(&str) -> Option<bool>, taken: &dyn Fn(&str) -> bool) -> Vec<&'a (String, String)> {
    before.iter().filter(|(v, l)| !l.is_empty() && now(v) == Some(false) && !taken(l)).collect()
}

/// Whether a volume (`\\?\Volume{…}\`) has a drive letter; None: there is no such volume.
fn has_letter(volume: &str) -> Option<bool> {
    Some(!letter_of(volume)?.is_empty())
}

/// "E:", "" = the volume has none; None: there is no such volume.
pub(crate) fn letter_of(volume: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::GetVolumePathNamesForVolumeNameW;
    let mut names = [0u16; 1024];
    let mut n = 0u32;
    unsafe { GetVolumePathNamesForVolumeNameW(&windows::core::HSTRING::from(volume), Some(&mut names), &mut n) }.ok()?;
    let names = String::from_utf16_lossy(&names[..(n as usize).min(names.len())]);
    Some(names.split('\0').filter(|p| p.len() == 3).find_map(drive).unwrap_or_default())
}

/// Gives the volumes that are still there the letters they had. `Clear` takes the letters away first, and
/// Windows remembers for a card reader's slot that it shall have none: after a card that stored no change,
/// every later card in that slot was missing from Explorer (13900KS, 2026-12-28 to 12-30).
fn letters_back(d: &WipeDisk) {
    use windows::Win32::Storage::FileSystem::{GetLogicalDrives, SetVolumeMountPointW};
    let taken = |l: &str| l.bytes().next().is_some_and(|c| unsafe { GetLogicalDrives() } & (1 << (c.to_ascii_uppercase() - b'A')) != 0);
    // after `Clear` Windows takes the partitions for gone, also on a card that stored no change: it has to read
    // the partition table again, and needs a moment to find the volumes
    match open(&d.path, false) {
        Ok(f) => {
            if let Err(e) = control(&f, windows::Win32::System::Ioctl::IOCTL_DISK_UPDATE_PROPERTIES, &[], 0) {
                log(&format!("  reading the partition table again: {e}"));
            }
        }
        Err(e) => log(&format!("  the disk can't be opened again: {e}")),
    }
    let _ = wait_for(10, || d.volumes.iter().all(|(v, l)| l.is_empty() || has_letter(v).is_some()).then_some(()));
    for (volume, letter) in without_letter(&d.volumes, &has_letter, &taken) {
        let r = unsafe { SetVolumeMountPointW(&windows::core::HSTRING::from(format!("{letter}\\")), &windows::core::HSTRING::from(volume.as_str())) };
        log(&format!("  the letter {letter} back: {r:?}"));
    }
}

/// (partition style, file system) of the one volume an empty disk gets. A stick or card up to 2 TB: what
/// cameras, phones and televisions read too.
fn layout(removable: bool, size: u64) -> (u16, &'static str) {
    match (removable, size <= 2 << 40) {
        (true, true) => (1, "exFAT"),
        (true, false) => (2, "exFAT"),
        _ => (2, "NTFS"),
    }
}

fn wait_for<T>(secs: u64, mut look: impl FnMut() -> Option<T>) -> Option<T> {
    let until = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(x) = look() {
            return Some(x);
        }
        if Instant::now() > until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// One volume over the whole empty disk; its drive letter. It gets the letter only once it is formatted:
/// Explorer asks to format a drive that appears without a file system.
fn make_volume(w: &WMIConnection, d: &WipeDisk) -> Result<String, String> {
    let (wanted, fs) = layout(d.removable, d.size);
    // Windows shows an empty stick or card as set up already (MBR) and refuses to do it again
    let now = style(w, d)?.unwrap_or(0);
    if now == 0 {
        call::<DiskPath>(w, &d.object, "Initialize", Initialize { PartitionStyle: wanted })?;
    }
    // type 7 is what NTFS and exFAT have on an MBR disk
    let mbr = (if now == 0 { wanted } else { now } == 1).then_some(7);
    call::<DiskPath>(w, &d.object, "CreatePartition", CreatePartition { UseMaximumSize: true, AssignDriveLetter: false, MbrType: mbr })?;
    let mine = || -> Option<PartitionPath> {
        let all = w.query::<PartitionPath>().ok()?;
        all.into_iter().filter(|p| p.DiskId.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(&d.path))).max_by_key(|p| p.Size)
    };
    let (part, volume) = wait_for(30, || {
        let p = mine()?;
        let at = p.AccessPaths.iter().flatten().find(|a| a.starts_with(r"\\?\Volume{"))?.clone();
        let v = w.query::<VolumePath>().ok()?.into_iter().find(|v| v.Path.as_deref() == Some(at.as_str()))?;
        Some((p, v))
    })
    .ok_or_else(|| tr!("Windows 没有认出新建的分区。"))?;
    let formatted = call::<VolumePath>(w, &volume.__Path, "Format", Format { FileSystem: fs.into(), Full: false });
    // also when that failed: without a letter nobody could format it by hand, nor use the next card in this slot
    let give = |path, any| call::<PartitionPath>(w, &part.__Path, "AddAccessPath", AddAccessPath { AccessPath: path, AssignDriveLetter: any });
    // the letter the drive had, which the user knows it by; another one only when that is taken by now
    let letter = match d.parts.iter().find(|p| !p.letter.is_empty()) {
        Some(p) => give(Some(format!("{}\\", p.letter)), None).or_else(|_| give(None, Some(true))),
        None => give(None, Some(true)),
    };
    formatted?;
    letter?;
    wait_for(15, || drive(&mine()?.DriveLetter?)).ok_or_else(|| tr!("新建的分区没有分到盘符。"))
}

/// Wipes the disk that `scan` named `key`. `confirmed`: the user has read what is on it and said that all of
/// it may go. `destroy`: the drive destroys its data too (`WipeDisk.thorough`); `volume`: one empty volume
/// afterwards, else the disk stays without partitions, as a Windows setup likes it best.
pub fn wipe(key: &str, confirmed: bool, destroy: bool, volume: bool, rep: &Reporter) -> Result<Wiped, String> {
    if !confirmed {
        return Err("not confirmed".into());
    }
    let changed = || tr!("这块硬盘和刚才看到的不一样了，或者已经拔掉。为了不清错，什么都没动，请重新查看后再选。");
    let mut d = scan()?.into_iter().find(|d| d.key == key).ok_or_else(changed)?;
    if !d.block.is_empty() {
        return Err(d.block);
    }
    may_wipe(d.bus_type)?;
    if destroy && d.thorough != "yes" {
        return Err(tr!("这块硬盘没说自己支持彻底擦除。"));
    }
    look_inside(&mut d);
    let model = if d.inside.is_empty() { &d.model } else { &d.inside };
    let name = format!("{model} ({}, disk {}, {} partitions)", fmt_size(d.size), d.number, d.parts.len());
    log(&format!("Wiping {name}: destroy the data {destroy}, one volume afterwards {volume}"));
    rep.send(TASK_ITEM, "run", &tr!("正在确认没有程序在用这块硬盘…"));
    release_volumes(&d)?;
    let table = head(&d).filter(|_| !d.parts.is_empty());
    let w = storage()?;
    rep.send(TASK_ITEM, "run", &tr!("正在删除所有分区…"));
    let unclear = |m: String| {
        log(&format!("  {name}: {m}"));
        Ok(Wiped { ok: false, messages: vec![m] })
    };
    if let Err(e) = clear(&w, &d) {
        letters_back(&d);
        // the error can come after part of the work: then "nothing was wiped" would be wrong
        return if changed_table(table.as_deref(), head(&d).as_deref()) {
            unclear(tr!("⚠ 清空到一半出错了：{e} 这块硬盘的分区表已经变了，上面的东西多半读不出来了。请重新查看，再清空一次。", e))
        } else {
            Err(e)
        };
    }
    // what Windows says about the disk now, not what the call answered: whether the whole disk is shown as one
    // partition from its first byte on (`new_table`), None while there is a real one
    let mut seen = None;
    let mut left = |secs| {
        wait_for(secs, || {
            seen = None;
            let t = ask(&w).ok()?;
            let row = t.disks.iter().find(|r| text(r, "Path") == d.path)?;
            let at: Vec<u64> = t.parts.iter().filter(|p| number(p, "DiskNumber") == number(row, "Number")).map(|p| number(p, "Offset")).collect();
            seen = Some(at.len());
            at.iter().all(|x| *x == 0).then_some(!at.is_empty())
        })
    };
    let mut gone = left(15);
    if kept(table.as_deref(), head(&d).as_deref()) {
        log(&format!("  {name}: the partition table on the disk is unchanged"));
        letters_back(&d);
        return Err(tr!("Windows 说已经清空，可是直接从盘上读，分区表一点没变：它没有把改动存下来，里面的东西都还在。这块硬盘或存储卡多半坏了，只能读，写不进去。"));
    }
    if gone == Some(true) {
        let empty = head(&d).is_some_and(|h| h.iter().all(|x| *x == 0));
        let made = if empty { new_table(&d) } else { Err("its start isn't empty".into()) };
        log(&format!("  {name}: Windows shows the whole disk as one partition; a new partition table: {made:?}"));
        gone = made.ok().and_then(|_| left(15)).filter(|whole| !whole);
    }
    if gone.is_none() && seen.is_none() {
        return unclear(tr!("⚠ Windows 说已经清空，但之后没能再读到这块硬盘，没法确认结果。请把它重新插好，再查看一遍。"));
    }
    if gone.is_none() {
        log(&format!("  {name}: partitions are still there"));
        letters_back(&d);
        return Err(tr!("Windows 说已经清空，但重新读取时还能看到分区。请重新查看。"));
    }
    log(&format!("  {name}: no partitions left"));
    let mut out = Wiped { ok: true, messages: vec![if d.parts.is_empty() { tr!("{model} 上本来就没有分区。", model) } else { tr!("{model} 上的 {n} 个分区已经全部删掉。", model, n = d.parts.len()) }] };
    if destroy {
        rep.send(TASK_ITEM, "run", &tr!("硬盘正在销毁数据，请不要关机或拔掉它…"));
        let before = open(&d.path, false).map(|f| samples(&f, d.size)).unwrap_or_default();
        match erase(&d, &before, rep) {
            Ok(m) => out.messages.push(m),
            Err(e) => {
                out.ok = false;
                out.messages.push(tr!("⚠ 彻底擦除没有成功，别当它已经擦干净：{e}", e));
            }
        }
    }
    if volume {
        rep.send(TASK_ITEM, "run", &tr!("正在格式化…"));
        match make_volume(&w, &d) {
            Ok(letter) => out.messages.push(tr!("现在它是一个空的盘 {letter}，可以直接存文件。", letter)),
            Err(e) => {
                out.ok = false;
                out.messages.push(tr!("⚠ 清空了，但没能格式化：{e}", e));
            }
        }
    } else {
        out.messages.push(tr!("它现在没有分区，在“此电脑”里看不到，这是正常的。装 Windows 时直接选它就行。"));
    }
    for m in &out.messages {
        log(&format!("  {m}"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmi::Variant;

    fn row(v: &[(&str, Variant)]) -> Row {
        v.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    /// Two callers, both behind `may_wipe`: whatever a page or a script calls, a development build leaves
    /// real disks alone.
    #[test]
    fn a_development_build_wipes_virtual_disks_only() {
        for bus in [NVME, 11, 7, 8, 12, 0] {
            assert!(wipe_rule(true, false, bus).is_err(), "bus {bus}");
            assert!(wipe_rule(true, true, bus).is_ok() && wipe_rule(false, false, bus).is_ok());
        }
        assert!(wipe_rule(true, false, FILE_BACKED).is_ok() && wipe_rule(true, false, VIRTUAL).is_ok());
        let source = include_str!("wipe.rs").split("#[cfg(test)]").next().unwrap();
        for f in ["fn clear(", "fn erase(", "fn new_table("] {
            let body = source.split_once(f).unwrap().1.split_once("\n}").unwrap().0;
            let (guard, act) = (body.find("may_wipe(d.bus_type)?;").unwrap(), body.find("\"Clear\"").or(body.find("control(&f, IOCTL_")).unwrap());
            assert!(guard < act, "{f}");
        }
        assert_eq!((source.matches("\"Clear\"").count(), source.matches("control(&f, IOCTL_STORAGE_REINITIALIZE_MEDIA").count()), (1, 1));
    }

    #[test]
    fn a_volume_gets_its_own_letter_back() {
        let all: Vec<(String, String)> = [("kept", "F:"), ("has one", "G:"), ("gone", "H:"), ("never had one", ""), ("its letter is taken", "D:")].map(|(v, l)| (v.into(), l.into())).into();
        let now = |v: &str| match v {
            "gone" => None,
            v => Some(v == "has one"),
        };
        assert_eq!(without_letter(&all, &now, &|l| l == "D:"), [&all[0]]);
        // read-only: Windows' own volume has a letter, a made-up one isn't there
        let c = scan_volume_of(&util::system_drive());
        assert_eq!((has_letter(&c), has_letter(r"\\?\Volume{00000000-0000-0000-0000-000000000000}\")), (Some(true), None));
    }

    fn scan_volume_of(drive: &str) -> String {
        use windows::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
        let mut b = [0u16; 64];
        unsafe { GetVolumeNameForVolumeMountPointW(&windows::core::HSTRING::from(format!("{}\\", drive.trim_end_matches('\\'))), &mut b) }.unwrap();
        String::from_utf16_lossy(&b).trim_end_matches('\0').to_string()
    }

    /// Takes the letter off the virtual disk whose file RIGWISE_WIPE_VHD names, as `Clear` does, and gives it back.
    #[test]
    #[ignore]
    fn live_letters_back() {
        let file = std::env::var("RIGWISE_WIPE_VHD").unwrap_or_default();
        if file.is_empty() {
            return println!("RIGWISE_WIPE_VHD isn't set");
        }
        let told = ask(&storage().unwrap()).unwrap();
        let n = told.disks.iter().find(|d| text(d, "Location").eq_ignore_ascii_case(&file)).map(|d| number(d, "Number") as u32).expect("the disk isn't attached");
        let find = || scan().unwrap().into_iter().find(|d| d.number == n).unwrap();
        let d = find();
        assert_eq!(d.bus_type, FILE_BACKED);
        let (volume, letter) = d.volumes.iter().find(|(_, l)| !l.is_empty()).cloned().expect("no letter");
        letters_back(&d);
        assert_eq!(has_letter(&volume), Some(true), "nothing to do");
        unsafe { windows::Win32::Storage::FileSystem::DeleteVolumeMountPointW(&windows::core::HSTRING::from(format!("{letter}\\"))) }.unwrap();
        assert_eq!(has_letter(&volume), Some(false));
        letters_back(&d);
        println!("{letter} gone and back: {:?}", find().volumes);
        assert_eq!(find().volumes, d.volumes);
    }

    /// The virtual disk whose file RIGWISE_WIPE_VHD names plays a card that stores no change: after `Clear` its
    /// start and end are written back as they were.
    #[test]
    #[ignore]
    fn live_letter_after_a_card_that_kept_all() {
        use std::os::windows::fs::FileExt;
        let file = std::env::var("RIGWISE_WIPE_VHD").unwrap_or_default();
        if file.is_empty() {
            return println!("RIGWISE_WIPE_VHD isn't set");
        }
        let w = storage().unwrap();
        let find = || {
            let n = ask(&w).unwrap().disks.iter().find(|d| text(d, "Location").eq_ignore_ascii_case(&file)).map(|d| number(d, "Number") as u32).expect("the disk isn't attached");
            scan().unwrap().into_iter().find(|d| d.number == n).unwrap()
        };
        let d = find();
        assert_eq!(d.bus_type, FILE_BACKED);
        assert!(d.volumes.iter().any(|(_, l)| !l.is_empty()), "no letter");
        const PIECE: usize = 4 << 20;
        let places = [0, d.size - PIECE as u64];
        let before = places.map(|at| {
            let mut b = vec![0u8; PIECE];
            assert_eq!(open(&d.path, false).unwrap().seek_read(&mut b, at).unwrap(), PIECE);
            b
        });
        release_volumes(&d).unwrap();
        clear(&w, &d).unwrap();
        println!("after Clear: {:?}", find().volumes);
        for (at, b) in places.iter().zip(&before) {
            assert_eq!(open(&d.path, true).unwrap().seek_write(b, *at).unwrap(), PIECE);
        }
        std::thread::sleep(Duration::from_secs(5));
        println!("5 s after everything was written back: {:?}", find().volumes);
        letters_back(&d);
        println!("after letters_back: {:?}", find().volumes);
        assert_eq!(find().volumes, d.volumes);
    }

    #[test]
    fn nothing_happens_without_the_users_word() {
        assert!(wipe("whatever", false, false, false, &Reporter::silent("test")).is_err());
    }

    #[test]
    fn volumes_name_their_disks() {
        let mut b = vec![0u8; 8 + 48];
        b[0] = 2;
        b[8] = 3;
        b[32] = 1;
        assert_eq!(extents(&b), Some(vec![3, 1]));
        assert_eq!(extents(&b[..20]), None, "cut short");
        assert_eq!(extents(&[0; 32]), None, "no disk isn't 'on no disk'");
    }

    /// This PC's own disk is never offered, whatever the storage classes say of it.
    #[test]
    fn the_running_windows_is_safe() {
        let used = in_use().unwrap();
        let system = disks_of(Path::new(&format!("{}\\", util::system_drive()))).unwrap();
        assert!(!system.is_empty() && system.iter().all(|d| used.contains_key(d)));
    }

    #[test]
    fn refused_for_what_it_is() {
        let disk = |k: &str| row(&[("BusType", Variant::UI2(NVME as u16)), (k, Variant::Bool(true))]);
        for k in ["IsBoot", "IsSystem", "BootFromDisk", "IsOffline", "IsReadOnly", "IsClustered"] {
            assert!(refused(&disk(k), &[]).is_some(), "{k}");
        }
        let gpt = |t: &str| row(&[("GptType", Variant::String(format!("{{{t}}}")))]);
        let mbr = |t: u16| row(&[("MbrType", Variant::UI2(t))]);
        assert_eq!(refused(&disk("Whatever"), &[&gpt(BASIC), &gpt(EFI), &gpt(RECOVERY), &mbr(7)]), None);
        for t in [gpt(SPACES), gpt(DYNAMIC[0]), gpt(DYNAMIC[1]), mbr(0x42)] {
            assert!(refused(&disk("Whatever"), &[&gpt(BASIC), &t]).is_some());
        }
        for bus in [ISCSI, STORAGE_SPACES] {
            assert!(refused(&row(&[("BusType", Variant::UI2(bus as u16))]), &[]).is_some());
        }
    }

    /// Another disk under the same number, or the same disk with something new on it, has another key.
    #[test]
    fn a_key_names_disk_and_content() {
        let disk = |path: &str, size: u64| row(&[("Path", Variant::String(path.into())), ("Size", Variant::UI8(size)), ("Number", Variant::UI4(1))]);
        let part = |offset: u64, size: u64| row(&[("Offset", Variant::UI8(offset)), ("Size", Variant::UI8(size)), ("GptType", Variant::String(format!("{{{}}}", BASIC.to_uppercase())))]);
        let (a, b) = (part(1 << 20, 1 << 30), part(1 << 31, 1 << 30));
        let key = key_of(&disk("one", 100), &[&a]);
        assert_eq!(key, key_of(&disk("one", 100), &[&a]));
        for other in [key_of(&disk("two", 100), &[&a]), key_of(&disk("one", 101), &[&a]), key_of(&disk("one", 100), &[&a, &b]), key_of(&disk("one", 100), &[&b]), key_of(&disk("one", 100), &[])] {
            assert_ne!(key, other);
        }
    }

    #[test]
    fn a_stick_has_one_name_on_every_page() {
        let d = |friendly: &str| row(&[("FriendlyName", Variant::String(friendly.into())), ("Model", Variant::String("ProductCode".into()))]);
        assert_eq!((name_of(&d("VendorCo ProductCode")).as_str(), name_of(&d(" ")).as_str()), ("VendorCo ProductCode", "ProductCode"));
    }

    #[test]
    fn letters() {
        assert_eq!((drive("D"), drive("\0"), drive("")), (Some("D:".to_string()), None, None));
        // Windows' own disk has C:, whatever type the letter arrives in
        let t = ask(&storage().unwrap()).unwrap();
        assert!(t.parts.iter().any(|p| drive(&text(p, "DriveLetter")).as_deref() == Some(util::system_drive().trim_end_matches('\\'))), "no partition has the letter of the running Windows");
    }

    #[test]
    fn partitions_are_named() {
        assert_eq!(part_kind(EFI, 0, false), "efi");
        assert_eq!(part_kind(RESERVED, 0, false), "reserved");
        assert_eq!(part_kind(RECOVERY, 0, false), "recovery");
        assert_eq!(part_kind(BASIC, 0, true), "windows");
        assert_eq!((part_kind(BASIC, 0, false), part_kind("", 7, false)), ("data", "data"));
        assert_eq!((part_kind(LINUX, 0, false), part_kind("", 0x83, false)), ("linux", "linux"));
        assert_eq!((part_kind("0657fd6d-a4ab-43c4-84e5-0933c84b4f4f", 0, false), part_kind("", 0xEE, false)), ("other", "other"));
    }

    #[test]
    fn what_lies_on_top() {
        let all = [(false, "b.txt"), (true, "Windows"), (true, "$RECYCLE.BIN"), (true, "System Volume Information"), (false, "pagefile.sys"), (true, "Games"), (false, "DumpStack.log.tmp")];
        assert_eq!(top_names(all.iter().map(|(d, n)| (*d, n.to_string())).collect()), (vec!["Games".to_string(), "Windows".into(), "b.txt".into()], 0));
        let (top, more) = top_names((0..11).map(|i| (true, format!("folder {i:02}"))).collect());
        assert_eq!((top.len(), more, top[0].as_str()), (TOP, 3, "folder 00"));
    }

    #[test]
    fn what_the_drive_says_of_itself() {
        let mut id = vec![0u8; 4096];
        assert_eq!(sanitize_method(&id), None);
        id[328] = 4; // overwrite only
        assert_eq!(sanitize_method(&id), None);
        id[328] = 6;
        assert_eq!(sanitize_method(&id), Some(1));
        id[328] = 7;
        assert_eq!(sanitize_method(&id), Some(2));
        assert_eq!(sanitize_method(&id[..100]), None);
        let page = |s: u8| sanitize_state(Some(&[0xff, 0xff, s | 0x18, 0]));
        assert_eq!((page(0), page(1), page(2), page(3), page(4)), (Sanitize::Unknown, Sanitize::Done, Sanitize::Running, Sanitize::Failed, Sanitize::Done));
        assert_eq!(sanitize_state(None), Sanitize::Unknown);
    }

    /// Never "destroyed" while a sample still reads as before, and no endless wait for a silent drive.
    #[test]
    fn what_counts_as_destroyed() {
        use Sanitize::*;
        let ok = |s, same, total, secs| verdict(s, same, total, secs).map(|r| r.is_ok());
        assert_eq!((ok(Done, Some(0), 200, 2), ok(Done, Some(1), 200, 2), ok(Done, Some(1), 200, 121)), (Some(true), None, Some(false)));
        assert_eq!((ok(Done, None, 200, 2), ok(Done, None, 200, 121)), (None, Some(true)));
        // little to compare: the log may still tell of an earlier sanitize, and a silent drive proves nothing
        for total in [0, 1, ENOUGH - 1] {
            assert_eq!((ok(Done, Some(0), total, 2), ok(Done, Some(0), total, 121), ok(Unknown, Some(0), total, 121)), (None, Some(true), Some(false)), "{total}");
        }
        assert_eq!((ok(Failed, Some(0), 200, 2), ok(Failed, Some(0), 200, 121)), (None, Some(false)));
        assert_eq!((ok(Unknown, Some(0), 200, 2), ok(Unknown, Some(0), 200, 121), ok(Unknown, Some(3), 200, 121), ok(Unknown, Some(0), 0, 121)), (None, Some(true), Some(false), Some(false)));
        assert_eq!((ok(Running, Some(0), 200, 1700), ok(Running, Some(9), 200, 1801)), (None, Some(false)));
    }

    #[test]
    fn a_stick_is_formatted_for_cameras_too() {
        assert_eq!(layout(false, 1 << 40), (2, "NTFS"));
        assert_eq!(layout(true, 64 << 30), (1, "exFAT"));
        assert_eq!(layout(true, 4 << 40), (2, "exFAT"));
    }

    /// The samples of a disk, and that they notice what is still there.
    #[test]
    fn samples_find_what_is_left() {
        let p = std::env::temp_dir().join(format!("rigwise-wipe-{}.bin", std::process::id()));
        let size = SAMPLES * SAMPLE as u64 * 2;
        let mut data = vec![0u8; size as usize];
        for (i, b) in data.iter_mut().enumerate().take(size as usize / 2) {
            *b = (i / 7) as u8;
        }
        std::fs::write(&p, &data).unwrap();
        let before = samples(&File::open(&p).unwrap(), size);
        assert_eq!(before.len() as u64, SAMPLES / 2, "empty places tell nothing");
        assert_eq!(left(&File::open(&p).unwrap(), &before), Some(before.len()));
        std::fs::write(&p, vec![0u8; size as usize]).unwrap();
        assert_eq!(left(&File::open(&p).unwrap(), &before), Some(0));
        std::fs::write(&p, b"short").unwrap();
        assert_eq!(left(&File::open(&p).unwrap(), &before), None, "unreadable isn't empty");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn a_disk_that_stores_nothing_is_not_called_empty() {
        let (table, zero) = ([0u8, 7, 9], [0u8; 3]);
        assert!(kept(Some(&table), Some(&table)));
        assert!(!kept(Some(&table), Some(&zero)) && !kept(Some(&zero), Some(&zero)) && !kept(Some(&table), None) && !kept(None, None));
    }

    #[test]
    fn half_a_wipe_is_not_called_nothing() {
        let old: Vec<u8> = (0..64 << 10).map(|i| i as u8).collect();
        let (mut table, mut later) = (old.clone(), old.clone());
        table[512] ^= 1;
        later[32 << 10] ^= 1; // a card's first volume can begin here
        assert!(changed_table(Some(&old), Some(&table)));
        assert!(!changed_table(Some(&old), Some(&later)) && !changed_table(Some(&old), Some(&old)));
        assert!(!changed_table(Some(&old), None) && !changed_table(None, Some(&old)));
    }

    #[test]
    fn a_volume_has_the_number_it_was_made_with() {
        let c = made_as(&format!("{}\\", util::system_drive()));
        assert!(c.len() == 8 && c != "00000000" && made_as(&format!("{}\\", util::system_drive())) == c, "{c}");
        assert_eq!((made_as(""), made_as(r"\\?\Volume{00000000-0000-0000-0000-000000000001}\\")), (String::new(), String::new()));
    }

    /// The folders asked for with a token are that account's (here: the desktop's, the same as this process's).
    /// `cargo test --lib live_own_folders -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_own_folders() {
        assert_eq!(crate::elevation::other_desktop(|_| ()), Ok(None), "the desktop is this account's");
        let with = crate::elevation::with_desktop(|t| own_folders(Some(t))).unwrap();
        assert_eq!((with.len(), &with), (10, &own_folders(None)));
        println!("{} folders, the same with and without the desktop's token", with.len());
    }

    /// Windows knows every parameter this module hands to its methods, by name and type. Calls none.
    /// `cargo test --lib live_wipe_parameters -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wipe_parameters() {
        let w = storage().unwrap();
        let check = |class: &str, method: &str, values: Vec<(&str, Variant)>| {
            let p = w.get_object(class).unwrap().get_method(method).unwrap().unwrap().spawn_instance().unwrap();
            for (k, v) in values {
                p.put_property(k, v.clone()).unwrap_or_else(|e| panic!("{class}.{method} {k}: {e}"));
                println!("{class}.{method} {k} = {:?}", p.get_property(k).unwrap());
            }
        };
        let (yes, no) = (Variant::Bool(true), Variant::Bool(false));
        check("MSFT_Disk", "Clear", vec![("RemoveData", yes.clone()), ("RemoveOEM", yes.clone())]);
        check("MSFT_Disk", "Initialize", vec![("PartitionStyle", Variant::UI2(2))]);
        check("MSFT_Disk", "CreatePartition", vec![("UseMaximumSize", yes.clone()), ("AssignDriveLetter", no.clone()), ("MbrType", Variant::UI2(7))]);
        check("MSFT_Partition", "AddAccessPath", vec![("AssignDriveLetter", yes), ("AccessPath", Variant::String("X:\\".into()))]);
        check("MSFT_Volume", "Format", vec![("FileSystem", Variant::String("NTFS".into())), ("Full", no)]);
    }

    /// What the page gets, read-only; elevated with the drives inside USB enclosures.
    /// `cargo test --lib live_wipe_list -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_wipe_list() {
        let t = Instant::now();
        println!("in use: {:?}", in_use());
        for d in list().unwrap() {
            println!("disk {} {} {} {} | removable {} | thorough {} | programs {} | block '{}' | key {} long", d.number, d.model, d.bus, fmt_size(d.size), d.removable, d.thorough, d.programs, d.block, d.key.len());
            for p in &d.parts {
                println!("    {:?}", p);
            }
        }
        println!("{} ms", t.elapsed().as_millis());
    }

    #[test]
    fn games_count_for_the_drive_they_are_on() {
        let base = std::env::temp_dir().join(format!("rigwise-steam-{}", std::process::id()));
        let (steam, second) = (base.join("Steam"), base.join("Second library"));
        for (dir, ids) in [(&steam, &["10", "228980"][..]), (&second, &["20", "30"][..])] {
            std::fs::create_dir_all(dir.join("steamapps")).unwrap();
            for id in ids {
                std::fs::write(dir.join(format!(r"steamapps\appmanifest_{id}.acf")), "").unwrap();
            }
        }
        let app = |key: &str, dir: String| crate::apps::InstalledApp { key_name: key.into(), dir, ..Default::default() };
        let apps = || vec![app("Steam", steam.to_string_lossy().into()), app("Steam App 20", r"C:\gone".into()), app("7-Zip", r"E:\7-Zip".into())];
        // without Steam's list: what the entries say
        assert_eq!(program_places(apps())[1..], [r"C:\gone", r"E:\7-Zip"]);
        let path = |p: &Path| format!("\t\t\"path\"\t\t\"{}\"\n", p.to_string_lossy().replace('\\', r"\\"));
        let list = format!("\"libraryfolders\"\n{{\n{}{}{}{}}}\n", path(&steam), path(&second), path(Path::new(r"\\server\games")), path(&base.join("not there")));
        std::fs::write(steam.join(r"steamapps\libraryfolders.vdf"), list).unwrap();
        let mut got = program_places(apps());
        got.sort();
        let mut want = vec![r"E:\7-Zip".to_string(), steam.to_string_lossy().into()];
        want.extend([steam.join(r"steamapps\appmanifest_10.acf"), second.join(r"steamapps\appmanifest_20.acf"), second.join(r"steamapps\appmanifest_30.acf")].map(|p| p.to_string_lossy().into_owned()));
        want.sort();
        assert_eq!(got, want);
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Wipes the virtual disk whose file RIGWISE_WIPE_VHD names (attached by hand), and no other; or the real one
    /// whose device path RIGWISE_WIPE_PATH names, only after its owner's yes (it needs RIGWISE_ALLOW_WIPE=1 too).
    /// RIGWISE_WIPE_VOLUME=1: one volume afterwards; RIGWISE_WIPE_CARD=1: the one a memory card gets.
    /// RIGWISE_WIPE_FAILS=1: it must be refused.
    #[test]
    #[ignore]
    fn live_wipe_vhd() {
        let (file, path) = (std::env::var("RIGWISE_WIPE_VHD").unwrap_or_default(), std::env::var("RIGWISE_WIPE_PATH").unwrap_or_default());
        if file.is_empty() && path.is_empty() {
            return println!("neither RIGWISE_WIPE_VHD nor RIGWISE_WIPE_PATH is set");
        }
        let set = |k: &str| std::env::var(k).is_ok_and(|v| v == "1");
        let told = ask(&storage().unwrap()).unwrap();
        let number_ = told.disks.iter().find(|d| if path.is_empty() { text(d, "Location").eq_ignore_ascii_case(&file) } else { text(d, "Path") == path }).map(|d| number(d, "Number") as u32).expect("the disk isn't attached");
        let find = || scan().unwrap().into_iter().find(|d| d.number == number_).unwrap();
        // without what is used: Windows writes to a fresh volume by itself
        let shape = |d: &WipeDisk| d.parts.iter().map(|p| (p.kind, p.letter.clone(), p.size)).collect::<Vec<_>>();
        let d = find();
        println!("before: {} {} '{}' {:?}", d.model, d.bus, d.block, d.parts);
        assert!(d.bus_type == FILE_BACKED || d.path == path);
        assert!(wipe(&format!("{}x", d.key), true, false, false, &Reporter::silent("test")).is_err(), "another key");
        assert!(wipe(&d.key, true, true, false, &Reporter::silent("test")).is_err(), "this disk can't destroy its data");
        assert_eq!(shape(&find()), shape(&d), "nothing may have changed yet");
        let t = Instant::now();
        let r = wipe(&d.key, true, false, set("RIGWISE_WIPE_VOLUME"), &Reporter::silent("test"));
        println!("{} ms: {r:?}", t.elapsed().as_millis());
        if set("RIGWISE_WIPE_FAILS") {
            assert!(r.is_err());
            assert_eq!(shape(&find()), shape(&d));
            return;
        }
        assert!(r.unwrap().ok);
        assert_eq!(find().parts.iter().filter(|p| p.kind != "reserved").count(), set("RIGWISE_WIPE_VOLUME") as usize);
        if set("RIGWISE_WIPE_CARD") {
            println!("as a card: {:?}", make_volume(&storage().unwrap(), &WipeDisk { removable: true, ..d.clone() }).unwrap());
        }
        println!("after: {:?}", find().parts);
        if set("RIGWISE_WIPE_VOLUME") || set("RIGWISE_WIPE_CARD") {
            let new = find().parts.into_iter().find(|p| p.kind == "data").expect("no volume");
            assert_eq!(new.fs, layout(d.removable || set("RIGWISE_WIPE_CARD"), d.size).1);
            assert!(new.size > d.size / 100 * 98, "the whole disk");
            let file = format!("{}\\try.txt", new.letter);
            std::fs::write(&file, "works").unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "works");
            std::fs::remove_file(&file).unwrap();
        }
        // an empty disk that stays empty is still the same one
        if set("RIGWISE_WIPE_VOLUME") || !d.parts.is_empty() {
            assert!(wipe(&d.key, true, false, false, &Reporter::silent("test")).is_err(), "the old key no longer fits");
        }
    }
}
