//! 磁盘空间 (space analysis): what takes the space on a drive. Read-only.
//!
//! One scan lists every folder of a fixed drive with FindFirstFileExW (basic info, large fetch) on
//! a few threads and keeps the folder tree in memory, so the page can open any folder afterwards
//! without listing it again. Nothing is changed or deleted: the page explains the known big items
//! (`dir_note` / `file_note`) and points at the page or Windows setting that cleans them safely.
//!
//! What a size means: a file's logical size, like Explorer's "大小". Files that live only in the
//! cloud (OneDrive "online only": RECALL_ON_DATA_ACCESS or OFFLINE) count 0 and are summed apart.
//! Compressed, sparse and WOF-compressed (CompactOS) files count what GetCompressedFileSizeW
//! reports. Junctions and symbolic links (any name-surrogate reparse tag) are not followed, so
//! nothing is counted twice through a link and nothing loops. Hard links count at every name, as
//! in Explorer: WinSxS shares most files with System32 and looks bigger than it is (its note says so).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use windows::core::HSTRING;
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetCompressedFileSizeW,
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW, FILE_ATTRIBUTE_COMPRESSED,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_SPARSE_FILE, FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};

use crate::util;

const DRIVE_FIXED: u32 = 3;
const IO_REPARSE_TAG_WOF: u32 = 0x8000_0017;
/// Reparse tags with this bit are "name surrogates": junctions, symbolic links, WSL links.
const NAME_SURROGATE: u32 = 0x2000_0000;
/// HRESULT of ERROR_ACCESS_DENIED.
const E_ACCESS_DENIED: i32 = 0x8007_0005_u32 as i32;
/// How many of the biggest files the "最大的文件" list keeps.
const BIG_N: usize = 100;
/// Smallest item worth listing under "值得注意".
const NOTABLE_MIN: u64 = 200 << 20;
const NOTABLE_N: usize = 24;
/// Most entries one folder view sends to the page; the rest is summed into one line.
const VIEW_N: usize = 300;

#[derive(Serialize, Clone, Debug)]
pub struct Drive {
    /// "C:\\"
    pub root: String,
    pub label: String,
    pub fs: String,
    pub total: u64,
    pub free: u64,
    /// The drive Windows runs from.
    pub system: bool,
}

fn wstr(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())])
}

/// Fixed drives, the system drive first.
pub fn drives() -> Vec<Drive> {
    let mut buf = [0u16; 512];
    let n = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    let sys = util::system_drive().to_uppercase();
    let mut out: Vec<Drive> = buf[..n.min(buf.len())]
        .split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .filter_map(|s| {
            let root = String::from_utf16_lossy(s);
            let h = HSTRING::from(root.as_str());
            if unsafe { GetDriveTypeW(&h) } != DRIVE_FIXED {
                return None;
            }
            let (mut total, mut free) = (0u64, 0u64);
            unsafe { GetDiskFreeSpaceExW(&h, None, Some(&mut total), Some(&mut free)) }.ok()?;
            let (mut label, mut fs) = ([0u16; 261], [0u16; 64]);
            let _ = unsafe { GetVolumeInformationW(&h, Some(&mut label), None, None, None, Some(&mut fs)) };
            Some(Drive { system: root.to_uppercase().starts_with(&sys), label: wstr(&label), fs: wstr(&fs), root, total, free })
        })
        .collect();
    out.sort_by_key(|d| (!d.system, d.root.clone()));
    out
}

// ------------------------------------------------------------------ the tree

struct Dir {
    name: Box<str>,
    parent: u32,
    /// Bytes of the files directly in it; after the scan, of everything below it.
    size: u64,
    /// Files directly in it, then everything below it.
    files: u64,
    /// Bytes and count of the files directly in it (kept for the "files in this folder" line).
    own: u64,
    own_files: u64,
    children: Vec<u32>,
    /// Could not be listed; after the scan, also when something below it could not be.
    denied: bool,
    /// A junction or symbolic link: not followed, size 0.
    link: bool,
}

impl Dir {
    fn new(name: &str, parent: u32, link: bool) -> Self {
        Dir { name: name.into(), parent, size: 0, files: 0, own: 0, own_files: 0, children: vec![], denied: false, link }
    }
}

/// A file kept for the lists: one of the biggest, or one with a note (hiberfil.sys, a virtual disk).
struct Found {
    size: u64,
    dir: u32,
    name: Box<str>,
}

struct Tree {
    root: String,
    dirs: Vec<Dir>,
    /// Biggest first.
    big: Vec<Found>,
    special: Vec<Found>,
}

impl Tree {
    fn path(&self, mut i: u32) -> String {
        let mut parts = vec![];
        while i != 0 {
            let d = &self.dirs[i as usize];
            parts.push(&*d.name);
            i = d.parent;
        }
        parts.reverse();
        parts.iter().fold(self.root.clone(), |p, n| join(&p, n))
    }

    /// The folder at `path` (as `path` built it), matched case-insensitively.
    fn find(&self, path: &str) -> Option<u32> {
        let rest = strip_prefix_ci(path, self.root.trim_end_matches('\\'))?;
        let mut i = 0u32;
        for part in rest.split('\\').filter(|s| !s.is_empty()) {
            i = *self.dirs[i as usize].children.iter().find(|&&c| self.dirs[c as usize].name.eq_ignore_ascii_case(part) || self.dirs[c as usize].name.to_lowercase() == part.to_lowercase())?;
        }
        Some(i)
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s.is_char_boundary(prefix.len()) && s[..prefix.len()].eq_ignore_ascii_case(prefix)).then(|| &s[prefix.len()..])
}

fn join(base: &str, name: &str) -> String {
    if base.ends_with('\\') {
        format!("{base}{name}")
    } else {
        format!("{base}\\{name}")
    }
}

static TREE: Mutex<Option<Tree>> = Mutex::new(None);
static CANCEL: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);

/// Stop the running scan (it returns an error and keeps no tree).
pub fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

// ------------------------------------------------------------------ listing one folder

#[derive(Default)]
struct Listing {
    dirs: Vec<(String, bool)>,
    size: u64,
    files: u64,
    cloud: u64,
    /// (size, name, has a note)
    found: Vec<(u64, String, bool)>,
}

/// Size on disk of a compressed, sparse or WOF-compressed file.
pub(crate) fn on_disk(path: &str) -> Option<u64> {
    let h = HSTRING::from(format!("\\\\?\\{path}"));
    let mut high = 0u32;
    let low = unsafe { GetCompressedFileSizeW(&h, Some(&mut high)) };
    if low == u32::MAX && unsafe { GetLastError() }.0 != 0 {
        return None;
    }
    Some((high as u64) << 32 | low as u64)
}

/// Files `file_note` may explain, kept apart from the biggest-files list so a full disk of game
/// data can't push them out of it.
fn special_file(name: &str, size: u64) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(n.as_str(), "hiberfil.sys" | "pagefile.sys" | "swapfile.sys" | "memory.dmp")
        || (size >= NOTABLE_MIN && [".vhdx", ".vhd", ".avhdx", ".vmdk", ".vdi", ".iso"].iter().any(|e| n.ends_with(e)))
}

/// Err(true) = access denied, Err(false) = gone or unreadable for another reason.
fn list(path: &str, big_min: u64) -> Result<Listing, bool> {
    let pattern = HSTRING::from(format!("\\\\?\\{}", join(path, "*")));
    let mut fd = WIN32_FIND_DATAW::default();
    let h = unsafe {
        FindFirstFileExW(&pattern, FindExInfoBasic, &mut fd as *mut _ as *mut _, FindExSearchNameMatch, None, FIND_FIRST_EX_LARGE_FETCH)
    }
    .map_err(|e| e.code().0 == E_ACCESS_DENIED)?;
    let mut l = Listing::default();
    loop {
        let name = wstr(&fd.cFileName);
        let a = fd.dwFileAttributes;
        let reparse = a & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0;
        let surrogate = reparse && fd.dwReserved0 & NAME_SURROGATE != 0;
        if name == "." || name == ".." {
        } else if a & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
            l.dirs.push((name, surrogate));
        } else if !surrogate {
            // a file symbolic link's target is counted where it lives
            let mut size = (fd.nFileSizeHigh as u64) << 32 | fd.nFileSizeLow as u64;
            l.files += 1;
            if a & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_OFFLINE.0) != 0 {
                l.cloud += size;
                size = 0;
            } else if a & (FILE_ATTRIBUTE_COMPRESSED.0 | FILE_ATTRIBUTE_SPARSE_FILE.0) != 0 || (reparse && fd.dwReserved0 == IO_REPARSE_TAG_WOF) {
                size = on_disk(&join(path, &name)).unwrap_or(size);
            }
            l.size += size;
            let special = special_file(&name, size);
            if special || (size > 0 && size >= big_min) {
                l.found.push((size, name, special));
            }
        }
        if unsafe { FindNextFileW(h, &mut fd) }.is_err() {
            break;
        }
    }
    let _ = unsafe { FindClose(h) };
    Ok(l)
}

// ------------------------------------------------------------------ the scan

struct State {
    dirs: Vec<Dir>,
    /// Folders still to list (index, path), last in first out to keep it short.
    queue: Vec<(u32, String)>,
    /// Folders queued or being listed.
    pending: usize,
    big: BinaryHeap<Reverse<(u64, u32, Box<str>)>>,
    special: Vec<Found>,
    current: u32,
    denied: u32,
    cloud: u64,
}

#[derive(Default)]
struct Counts {
    files: AtomicU64,
    dirs: AtomicU64,
    bytes: AtomicU64,
}

#[derive(Serialize, Clone, Debug)]
pub struct ScanProgress {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub current: String,
    /// Bytes found against the drive's used space (an estimate: hard links count twice).
    pub percent: f64,
}

fn work(st: &Mutex<State>, cv: &Condvar, big_min: &AtomicU64, counts: &Counts) {
    loop {
        let (idx, path) = {
            let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if CANCEL.load(Ordering::Relaxed) {
                    cv.notify_all();
                    return;
                }
                if let Some(w) = s.queue.pop() {
                    s.current = w.0;
                    break w;
                }
                if s.pending == 0 {
                    cv.notify_all();
                    return;
                }
                s = cv.wait(s).unwrap();
            }
        };
        let res = list(&path, big_min.load(Ordering::Relaxed));
        let mut s = st.lock().unwrap_or_else(|e| e.into_inner());
        match res {
            Err(denied) => {
                if denied {
                    s.dirs[idx as usize].denied = true;
                    s.denied += 1;
                }
            }
            Ok(l) => {
                counts.files.fetch_add(l.files, Ordering::Relaxed);
                counts.bytes.fetch_add(l.size, Ordering::Relaxed);
                counts.dirs.fetch_add(l.dirs.len() as u64, Ordering::Relaxed);
                s.cloud += l.cloud;
                {
                    let d = &mut s.dirs[idx as usize];
                    (d.size, d.files, d.own, d.own_files) = (l.size, l.files, l.size, l.files);
                }
                for (size, name, special) in l.found {
                    if special {
                        s.special.push(Found { size, dir: idx, name: name.as_str().into() });
                    }
                    if size > 0 && size >= big_min.load(Ordering::Relaxed) {
                        s.big.push(Reverse((size, idx, name.into())));
                        if s.big.len() > BIG_N {
                            s.big.pop();
                        }
                        if s.big.len() == BIG_N {
                            let min = s.big.peek().map_or(0, |Reverse((m, _, _))| *m);
                            big_min.store(min, Ordering::Relaxed);
                        }
                    }
                }
                for (name, link) in l.dirs {
                    let child = s.dirs.len() as u32;
                    s.dirs.push(Dir::new(&name, idx, link));
                    s.dirs[idx as usize].children.push(child);
                    if !link {
                        let p = join(&path, &name);
                        s.queue.push((child, p));
                        s.pending += 1;
                    }
                }
            }
        }
        s.pending -= 1;
        drop(s);
        cv.notify_all();
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Action {
    /// "page" (a page of this app) or "settings" (an ms-settings page `open_settings` allows).
    pub kind: &'static str,
    pub target: &'static str,
    pub label: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct Note {
    /// system / clean / user / chat / game / vm / cache / app / cloud
    pub kind: &'static str,
    pub text: String,
    pub action: Option<Action>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Item {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub dir: bool,
    pub files: u64,
    /// Something in it could not be read, so its size is a lower bound.
    pub denied: bool,
    pub link: bool,
    pub note: Option<Note>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Summary {
    pub drive: Drive,
    /// Bytes found in files.
    pub scanned: u64,
    pub files: u64,
    pub dirs: u64,
    /// Folders that could not be listed.
    pub denied: u32,
    /// Bytes of files that are only in the cloud (not counted).
    pub cloud: u64,
    /// Space System Restore uses on this drive (administrator only).
    pub restore_points: Option<u64>,
    pub restore_note: Note,
    pub elapsed_ms: u64,
    pub admin: bool,
    pub notable: Vec<Item>,
    pub big: Vec<Item>,
}

/// List the whole drive `root` ("C:\\"); `progress` is called about three times a second.
pub fn scan(root: &str, progress: impl Fn(ScanProgress)) -> Result<Summary, String> {
    let drive = drives().into_iter().find(|d| d.root.eq_ignore_ascii_case(root)).ok_or_else(|| tr!("只能分析这台电脑上的本地硬盘"))?;
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err(tr!("已经在分析了，请等它完成"));
    }
    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            RUNNING.store(false, Ordering::SeqCst);
        }
    }
    let _running = Running;
    CANCEL.store(false, Ordering::SeqCst);
    *TREE.lock().unwrap_or_else(|e| e.into_inner()) = None; // free the last tree before building the next
    util::log(&tr!("磁盘空间：开始分析 {drive}", drive = drive.root));
    let start = Instant::now();
    let root = drive.root.clone();
    let st = Mutex::new(State {
        dirs: vec![Dir::new(root.trim_end_matches('\\'), 0, false)],
        queue: vec![(0, root.clone())],
        pending: 1,
        big: BinaryHeap::new(),
        special: vec![],
        current: 0,
        denied: 0,
        cloud: 0,
    });
    let cv = Condvar::new();
    let big_min = AtomicU64::new(0);
    let counts = Counts::default();
    let used = drive.total.saturating_sub(drive.free).max(1);
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8);
    std::thread::scope(|sc| {
        for _ in 0..threads {
            sc.spawn(|| work(&st, &cv, &big_min, &counts));
        }
        loop {
            std::thread::sleep(Duration::from_millis(300));
            let (done, current) = {
                let s = st.lock().unwrap_or_else(|e| e.into_inner());
                let done = s.pending == 0 || CANCEL.load(Ordering::Relaxed);
                let current = if done { String::new() } else { path_in(&root, &s.dirs, s.current) };
                (done, current)
            };
            if done {
                break;
            }
            let bytes = counts.bytes.load(Ordering::Relaxed);
            progress(ScanProgress {
                files: counts.files.load(Ordering::Relaxed),
                dirs: counts.dirs.load(Ordering::Relaxed),
                bytes,
                current,
                percent: (bytes as f64 / used as f64 * 100.0).min(99.0),
            });
        }
    });
    if CANCEL.swap(false, Ordering::SeqCst) {
        util::log(&tr!("磁盘空间：已停止分析 {drive}", drive = drive.root));
        return Err(tr!("已停止分析"));
    }
    let s = st.into_inner().unwrap();
    let (denied, cloud) = (s.denied, s.cloud);
    let mut dirs = s.dirs;
    // A child always comes after its parent: add the totals up from the end.
    for i in (1..dirs.len()).rev() {
        let (size, files, denied, p) = (dirs[i].size, dirs[i].files, dirs[i].denied, dirs[i].parent as usize);
        let up = &mut dirs[p];
        up.size += size;
        up.files += files;
        up.denied |= denied;
    }
    let sizes: Vec<u64> = dirs.iter().map(|d| d.size).collect();
    for d in &mut dirs {
        d.children.sort_by_key(|&c| Reverse(sizes[c as usize]));
    }
    let big = s.big.into_sorted_vec().into_iter().map(|Reverse((size, dir, name))| Found { size, dir, name }).collect();
    let tree = Tree { root: root.clone(), dirs, big, special: s.special };
    let ctx = Ctx::new();
    let scanned = tree.dirs[0].size;
    let files = tree.dirs[0].files;
    let notable = notables(&tree, &ctx);
    let big: Vec<Item> = tree
        .big
        .iter()
        .map(|f| {
            let path = join(&tree.path(f.dir), &f.name);
            let note = file_note(&path, &ctx).or_else(|| folder_note(&tree, f.dir, &ctx));
            Item { note, name: f.name.to_string(), path, size: f.size, dir: false, files: 1, denied: false, link: false }
        })
        .collect();
    let elapsed_ms = start.elapsed().as_millis() as u64;
    let (size, secs) = (util::fmt_size(scanned), elapsed_ms / 1000);
    util::log(&tr!("磁盘空间：{drive} 分析完成，{files} 个文件共 {size}，{denied} 个文件夹没有权限读取，用时 {secs} 秒", drive = drive.root, files, size, denied, secs));
    let summary = Summary {
        restore_points: restore_points(&drive.root),
        restore_note: restore_note(),
        dirs: tree.dirs.len() as u64 - 1,
        drive,
        scanned,
        files,
        denied,
        cloud,
        elapsed_ms,
        admin: util::is_admin(),
        notable,
        big,
    };
    *TREE.lock().unwrap_or_else(|e| e.into_inner()) = Some(tree);
    Ok(summary)
}

fn path_in(root: &str, dirs: &[Dir], mut i: u32) -> String {
    let mut parts = vec![];
    while i != 0 && (i as usize) < dirs.len() {
        parts.push(&*dirs[i as usize].name);
        i = dirs[i as usize].parent;
    }
    parts.reverse();
    parts.iter().fold(root.to_string(), |p, n| join(&p, n))
}

/// The note of the nearest folder around `dir` that has one ("Steam：装好的游戏…" for a game's
/// data file), so the biggest-files list says what a file belongs to.
fn folder_note(t: &Tree, mut dir: u32, c: &Ctx) -> Option<Note> {
    loop {
        if dir == 0 {
            return None;
        }
        if let Some((n, _)) = dir_note(&t.path(dir), c) {
            return Some(n);
        }
        dir = t.dirs[dir as usize].parent;
    }
}

fn item(t: &Tree, i: u32, path: String, note: Option<Note>) -> Item {
    let d = &t.dirs[i as usize];
    Item { name: d.name.to_string(), path, size: d.size, dir: true, files: d.files, denied: d.denied, link: d.link, note }
}

/// Known big items, biggest first: folders and files with a note, at least `NOTABLE_MIN`.
fn notables(t: &Tree, c: &Ctx) -> Vec<Item> {
    let mut out = vec![];
    let mut stack = vec![(0u32, t.root.clone())];
    while let Some((i, path)) = stack.pop() {
        let d = &t.dirs[i as usize];
        if d.size < NOTABLE_MIN {
            continue; // nothing below it can be bigger
        }
        let found = if i == 0 { None } else { dir_note(&path, c) };
        let descend = found.as_ref().is_none_or(|(_, descend)| *descend);
        if descend {
            for &ch in &d.children {
                let cd = &t.dirs[ch as usize];
                if !cd.link {
                    stack.push((ch, join(&path, &cd.name)));
                }
            }
        }
        if let Some((note, _)) = found {
            out.push(item(t, i, path, Some(note)));
        }
    }
    for f in t.special.iter().filter(|f| f.size >= NOTABLE_MIN) {
        let path = join(&t.path(f.dir), &f.name);
        if let Some(note) = file_note(&path, c) {
            out.push(Item { name: f.name.to_string(), path, size: f.size, dir: false, files: 1, denied: false, link: false, note: Some(note) });
        }
    }
    out.sort_by_key(|x| Reverse(x.size));
    out.truncate(NOTABLE_N);
    out
}

#[derive(Serialize, Clone, Debug)]
pub struct View {
    pub path: String,
    pub size: u64,
    pub files: u64,
    pub denied: bool,
    /// Files directly in this folder (one line in the list).
    pub own: u64,
    pub own_files: u64,
    pub items: Vec<Item>,
    /// Entries left out of `items`, and their total size.
    pub more: u64,
    pub more_size: u64,
    /// (name, path) from the drive down to this folder.
    pub crumbs: Vec<(String, String)>,
}

/// The subfolders of `path` from the last scan, biggest first.
pub fn children(path: &str) -> Result<View, String> {
    let g = TREE.lock().unwrap_or_else(|e| e.into_inner());
    let t = g.as_ref().ok_or_else(|| tr!("请先分析硬盘"))?;
    let i = t.find(path).ok_or_else(|| tr!("上次分析的结果里没有这个文件夹：{path}", path))?;
    let ctx = Ctx::new();
    let base = t.path(i);
    let d = &t.dirs[i as usize];
    let items: Vec<Item> = d
        .children
        .iter()
        .take(VIEW_N)
        .map(|&ch| {
            let p = join(&base, &t.dirs[ch as usize].name);
            let note = dir_note(&p, &ctx).map(|(n, _)| n);
            item(t, ch, p, note)
        })
        .collect();
    let rest = d.children.iter().skip(VIEW_N);
    let more_size = rest.clone().map(|&ch| t.dirs[ch as usize].size).sum();
    let mut crumbs = vec![];
    let mut j = i;
    loop {
        crumbs.push((t.dirs[j as usize].name.to_string(), t.path(j)));
        if j == 0 {
            break;
        }
        j = t.dirs[j as usize].parent;
    }
    crumbs.reverse();
    Ok(View {
        path: base,
        size: d.size,
        files: d.files,
        denied: d.denied,
        own: d.own,
        own_files: d.own_files,
        items,
        more: rest.count() as u64,
        more_size,
        crumbs,
    })
}

/// Show a folder or file of the last scan in Explorer (as the signed-in user: Explorer hands the
/// window to the running shell). Files are only ever selected, never opened.
/// Shows `path` in Explorer (a file selected in its folder). Returns a note for the window when
/// Explorer won't list the file with this user's settings: the biggest files on a system drive are
/// usually hiberfil.sys and pagefile.sys, protected system files that a fresh Windows hides, so
/// 打开 showed C:\ with nothing selected (AERO 15, 2026-12-16).
pub fn reveal(path: &str) -> Result<String, String> {
    if path.contains('"') {
        return Err(tr!("路径不对"));
    }
    let known = {
        let g = TREE.lock().unwrap_or_else(|e| e.into_inner());
        let t = g.as_ref().ok_or_else(|| tr!("请先分析硬盘"))?;
        t.find(path).is_some() || strip_prefix_ci(path, t.root.trim_end_matches('\\')).is_some_and(|_| std::path::Path::new(path).is_file())
    };
    if !known {
        return Err(tr!("上次分析的结果里没有这个位置：{path}", path));
    }
    show_in_explorer(path)
}

/// Shows a folder or file in Explorer (a file selected in its folder, never opened); the note for
/// a file Explorer hides with this user's settings, see `reveal`. Callers check the path is one
/// they listed.
pub fn show_in_explorer(path: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    if path.contains('"') {
        return Err(tr!("路径不对"));
    }
    let p = std::path::Path::new(path);
    let mut cmd = std::process::Command::new("explorer.exe");
    cmd.env_remove("WEBVIEW2_USER_DATA_FOLDER");
    if p.is_dir() {
        // the trailing backslash makes Explorer treat it as a folder whatever its name
        cmd.raw_arg(format!("\"{}\\\"", path.trim_end_matches('\\')));
    } else if p.exists() {
        cmd.raw_arg(format!("/select,\"{path}\""));
    } else {
        return Err(tr!("它已经不在了：{path}", path));
    }
    cmd.spawn().map_err(|e| tr!("打不开资源管理器：{e}", e))?;
    if p.is_dir() {
        return Ok(String::new());
    }
    use std::os::windows::fs::MetadataExt;
    let attrs = std::fs::metadata(p).map(|m| m.file_attributes()).unwrap_or(0);
    let adv = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced");
    let on = |v: &str| adv.as_ref().ok().and_then(|k| k.get_value::<u32, _>(v).ok()) == Some(1);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(match explorer_hides(attrs, on("Hidden"), on("ShowSuperHidden")) {
        Some(true) => tr!("{name} 是受保护的系统文件，资源管理器默认不显示它，所以打开的文件夹里看不到。", name),
        Some(false) => tr!("{name} 是隐藏文件，资源管理器现在不显示隐藏的项目，所以打开的文件夹里看不到它。", name),
        None => String::new(),
    })
}

/// Whether Explorer leaves a file with these attributes out of its folder view: Some(true) for a
/// protected operating-system file (hidden + system; listed only with "Hidden items" on, Advanced\Hidden
/// = 1, and "Hide protected operating system files" off, ShowSuperHidden = 1), Some(false) for a
/// hidden file while hidden items are off, None when Explorer lists it.
fn explorer_hides(attrs: u32, show_hidden: bool, show_super: bool) -> Option<bool> {
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    if attrs & HIDDEN == 0 {
        return None;
    }
    let protected = attrs & SYSTEM != 0;
    let listed = show_hidden && (!protected || show_super);
    (!listed).then_some(protected)
}

/// Bytes System Restore's shadow copies use on `root` ("C:\\"). Needs administrator rights.
fn restore_points(root: &str) -> Option<u64> {
    if !util::is_admin() {
        return None;
    }
    let w = crate::system::wmi().ok()?;
    let letter = root.trim_end_matches('\\').to_uppercase();
    let vol = crate::system::wmi_query(&w, "SELECT DeviceID, DriveLetter FROM Win32_Volume")
        .ok()?
        .into_iter()
        .find(|r| crate::system::var_str(r.get("DriveLetter")).eq_ignore_ascii_case(&letter))
        .map(|r| crate::system::var_str(r.get("DeviceID")))?;
    let guid = |s: &str| s.find("Volume{").and_then(|a| s[a..].find('}').map(|b| s[a..a + b + 1].to_lowercase()));
    let want = guid(&vol)?;
    let rows = crate::system::wmi_query(&w, "SELECT UsedSpace, Volume FROM Win32_ShadowStorage").ok()?;
    let mut found = false;
    let mut used = 0u64;
    for r in rows {
        if guid(&crate::system::var_str(r.get("Volume"))).as_deref() == Some(want.as_str()) {
            found = true;
            used += crate::system::var_str(r.get("UsedSpace")).parse::<u64>().unwrap_or(0);
        }
    }
    // no shadow storage on the volume = restore points take nothing there
    Some(if found { used } else { 0 })
}

// ------------------------------------------------------------------ what the big items are

/// Paths the notes compare against: lower case, no trailing backslash ("" = unknown).
struct Ctx {
    sys: String,
    windir: String,
    pf: String,
    pf86: String,
    pdata: String,
    profile: String,
    local: String,
    roaming: String,
    temp: Vec<String>,
    /// the junk cleaner's minimum age for temp files (setting `temp_min_age_hours`)
    temp_hours: u32,
    user_dirs: Vec<String>,
    downloads: String,
    documents: String,
    onedrive: Vec<String>,
}

fn low(p: &str) -> String {
    p.trim().trim_end_matches('\\').replace('/', "\\").to_lowercase()
}

impl Ctx {
    fn new() -> Self {
        use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos};
        let env = |k: &str| low(&util::env(k));
        let kf = |id| util::known_folder(id).map(|p| low(&p.to_string_lossy())).unwrap_or_default();
        let (profile, local) = (env("USERPROFILE"), env("LOCALAPPDATA"));
        let downloads = kf(&FOLDERID_Downloads);
        let downloads = if downloads.is_empty() && !profile.is_empty() { format!("{profile}\\downloads") } else { downloads };
        let documents = kf(&FOLDERID_Documents);
        let documents = if documents.is_empty() && !profile.is_empty() { format!("{profile}\\documents") } else { documents };
        let mut temp = vec![env("TEMP"), util::user_temp_dir().map(|p| low(&p.to_string_lossy())).unwrap_or_default()];
        if !local.is_empty() {
            temp.push(format!("{local}\\temp"));
        }
        temp.retain(|t| !t.is_empty());
        Ctx {
            sys: low(&util::system_drive()),
            windir: env("windir"),
            pf: env("ProgramFiles"),
            pf86: env("ProgramFiles(x86)"),
            pdata: env("ProgramData"),
            roaming: env("APPDATA"),
            temp,
            temp_hours: crate::settings::load().temp_min_age_hours,
            user_dirs: [kf(&FOLDERID_Desktop), documents.clone(), kf(&FOLDERID_Pictures), kf(&FOLDERID_Videos), kf(&FOLDERID_Music)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect(),
            onedrive: ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"].iter().map(|k| env(k)).filter(|s| !s.is_empty()).collect(),
            downloads,
            documents,
            profile,
            local,
        }
    }
}

fn page(target: &'static str, label: String) -> Option<Action> {
    Some(Action { kind: "page", target, label })
}

fn settings(target: &'static str, label: String) -> Option<Action> {
    Some(Action { kind: "settings", target, label })
}

fn note(kind: &'static str, text: String, action: Option<Action>) -> Note {
    Note { kind, text, action }
}

fn junk(text: String) -> Note {
    note("clean", text, page("junk", tr!("去垃圾清理")))
}

fn storage(text: String) -> Note {
    note("clean", text, settings("storagesense", tr!("打开存储设置")))
}

fn restore_note() -> Note {
    note("system", tr!("系统还原点和卷影副本，普通程序看不到里面。想少占一点，可以在 控制面板 → 系统 → 系统保护 → 配置 里调小“最大使用量”。"), None)
}

/// What a folder is, and whether the "值得注意" list should look further inside it.
fn dir_note(path: &str, c: &Ctx) -> Option<(Note, bool)> {
    let p = low(path);
    let name = p.rsplit('\\').next().unwrap_or("").to_string();
    let parent = p.rsplit_once('\\').map(|(a, _)| a.to_string()).unwrap_or_default();
    let at = |base: &str, rel: &str| !base.is_empty() && p == format!("{base}\\{rel}");
    let is = |x: &str| !x.is_empty() && p == x;
    let stop = |n: Note| Some((n, false));
    let go = |n: Note| Some((n, true));

    // Windows
    if at(&c.windir, "winsxs") {
        return stop(note("system", tr!("Windows 组件存储：系统更新和 Windows 功能要用的文件，不能手动删。显示的大小偏大，因为里面很多文件和 System32 是同一份。被新版本替换掉的旧组件，可以在“系统修复”里用“清理组件存储”删掉。"), page("repair", tr!("去系统修复"))));
    }
    if at(&c.windir, "installer") {
        return stop(note("system", tr!("已装软件的安装缓存（.msi / .msp），更新、修复和卸载这些软件时要用。不要手动删：删了以后有的软件就没法更新或卸载了。"), None));
    }
    if at(&c.windir, "softwaredistribution") {
        return stop(junk(tr!("Windows 更新的下载缓存和更新记录。已经装好的更新留下的安装包，可以在“垃圾清理”里清理。")));
    }
    if at(&c.windir, "system32\\driverstore") {
        return stop(junk(tr!("驱动仓库：装过的每个驱动都在这里留一份，旧显卡驱动一个就可能上 GB。被新版本替代、没在使用的旧驱动，可以在“垃圾清理”里的“旧版本驱动包”删除。")));
    }
    if at(&c.windir, "minidump") || at(&c.windir, "livekernelreports") || at(&c.local, "crashdumps") {
        return stop(junk(tr!("系统或程序出错时留下的内存转储，排查蓝屏和崩溃时有用。不需要的话，可以在“垃圾清理”里的“崩溃转储文件”删除。")));
    }
    if at(&c.windir, "temp") || c.temp.iter().any(|t| is(t)) {
        // the junk page counts only what is older than the setting: on the 13900KS 17.9 GB here against
        // 185 MB there, nearly all of it a running program's working folder
        return stop(junk(if c.temp_hours > 0 {
            tr!("临时文件：程序运行时留下的，大多已经没用了。可以在“垃圾清理”里清理：正在用的，和最近 {h} 小时内改过的（多半还在用），都会跳过，所以那边算出来的可能比这里小得多。", h = c.temp_hours)
        } else {
            tr!("临时文件：程序运行时留下的，大多已经没用了。可以在“垃圾清理”里清理（正在用的会自动跳过）。")
        }));
    }
    // the system drive's root
    if at(&c.sys, "windows.old") {
        return stop(storage(tr!("升级 Windows 之前的旧系统，升级后 10 天内可以用它退回旧版本，之后 Windows 会自动删除。确定不退回的话，可以在 设置 → 系统 → 存储 → 临时文件 里勾选“以前的 Windows 安装”删除。")));
    }
    if ["$windows.~bt", "$windows.~ws", "esd", "$getcurrent", "$sysreset"].iter().any(|r| at(&c.sys, r)) {
        return stop(storage(tr!("Windows 升级或重置时留下的临时安装文件。可以在 设置 → 系统 → 存储 → 临时文件 里删除。")));
    }
    if name == "$recycle.bin" && parent.len() == 2 {
        return stop(junk(tr!("回收站：删除的文件先放在这里。清空回收站就能腾出空间（“垃圾清理”里也可以清空）。")));
    }
    if name == "system volume information" && parent.len() == 2 {
        return stop(restore_note());
    }
    if at(&c.sys, "nvidia") || at(&c.sys, "amd") || at(&c.pdata, "nvidia corporation\\downloader") {
        return stop(junk(tr!("显卡驱动安装时解压出来的文件，装完就没用了。可以在“垃圾清理”里清理。")));
    }
    // ProgramData
    if at(&c.pdata, "package cache") {
        return stop(note("app", tr!("软件安装程序（Visual Studio、.NET、VC++ 运行库等）留下的安装包缓存，修复和卸载这些软件时要用。不建议手动删。"), None));
    }
    if at(&c.pdata, "microsoft\\windows\\wer") || at(&c.local, "microsoft\\windows\\wer") {
        return stop(junk(tr!("程序崩溃后生成的错误报告。可以在“垃圾清理”里清理。")));
    }
    if at(&c.local, "microsoft\\windows\\explorer") {
        return stop(junk(tr!("资源管理器的缩略图缓存，删了会自动重新生成。可以在“垃圾清理”里清理。")));
    }
    // chat apps (also where people moved their storage folder)
    let chat = |app: String| stop(note("chat", tr!("{app}：聊天记录、图片、视频和收到的文件。不要直接在这里删，可能弄坏聊天记录。在它的设置里找“存储空间”或“文件管理”，可以按聊天清理，也可以把存储位置改到其他硬盘。", app), None));
    match name.as_str() {
        "wechat files" | "xwechat_files" => return chat(tr!("微信")),
        "tencent files" => return chat("QQ".into()),
        "wxwork" if parent == c.documents => return chat(tr!("企业微信")),
        _ => {}
    }
    // game libraries
    let game = |app: &str| stop(note("game", tr!("{app}：装好的游戏。不玩的在 {app} 里卸载；也可以在它的设置里把游戏库换到其他硬盘，以后装的游戏就不占这里了。", app), None));
    if name == "steamapps" {
        return game("Steam");
    }
    if at(&c.pf, "epic games") {
        return game("Epic Games");
    }
    if at(&c.pf86, "ubisoft\\ubisoft game launcher\\games") {
        return game("Ubisoft Connect");
    }
    if at(&c.pf, "ea games") {
        return game("EA app");
    }
    if at(&c.sys, "riot games") {
        return game("Riot Client");
    }
    if name == "xboxgames" && parent.len() == 2 {
        return game("Xbox");
    }
    if name == "wegameapps" {
        return game("WeGame");
    }
    // virtual machines and WSL
    if (parent == format!("{}\\packages", c.local) && name.starts_with("canonicalgrouplimited.")) || at(&c.local, "wsl") {
        return stop(note("vm", tr!("{app} 的虚拟磁盘：整个 Linux 系统都在里面。在 Linux 里删文件，这个磁盘文件不会自动变小。不要直接删这个文件夹，会丢掉整个系统。", app = "WSL"), None));
    }
    if at(&c.local, "docker") || at(&c.pdata, "docker") {
        return stop(note("vm", tr!("Docker 的镜像、容器和数据卷。不用的镜像在 Docker Desktop 里删除，或者运行 docker system prune。不要直接删这个文件夹。"), None));
    }
    let vm = |app: &str| stop(note("vm", tr!("{app}：虚拟机的磁盘文件。不用的虚拟机在 {app} 里删除，不要直接删文件。", app), None));
    if at(&c.profile, "virtualbox vms") {
        return vm("VirtualBox");
    }
    if at(&c.pdata, "microsoft\\windows\\virtual hard disks") {
        return vm("Hyper-V");
    }
    if at(&c.documents, "virtual machines") {
        return vm("VMware");
    }
    // developer caches and AI models
    let dev = |app: &str| stop(note("cache", tr!("{app} 的下载缓存。删掉不影响已经做好的项目，下次用到时会重新下载；用 {app} 自己的清理命令更稳妥。", app), None));
    for (base, rel, app) in [
        (&c.profile, ".gradle", "Gradle"),
        (&c.profile, ".m2", "Maven"),
        (&c.profile, ".nuget\\packages", "NuGet"),
        (&c.profile, ".cargo\\registry", "Cargo"),
        (&c.local, "pip\\cache", "pip"),
        (&c.local, "npm-cache", "npm"),
        (&c.local, "yarn\\cache", "Yarn"),
        (&c.local, "pnpm", "pnpm"),
    ] {
        if at(base, rel) {
            return dev(app);
        }
    }
    let ai = |app: &str| stop(note("cache", tr!("{app} 下载的 AI 模型，一个就可能有几 GB 到几十 GB。不用的模型在 {app} 里删除。", app), None));
    if at(&c.profile, ".cache\\huggingface") {
        return ai("Hugging Face");
    }
    if at(&c.profile, ".ollama\\models") {
        return ai("Ollama");
    }
    if at(&c.profile, ".lmstudio\\models") || at(&c.profile, ".cache\\lm-studio") {
        return ai("LM Studio");
    }
    // browsers
    let browser = |app: &str| stop(note("app", tr!("{app} 的个人资料：书签、密码、历史记录和网页缓存。不要直接删；清缓存在 {app} 的 设置 → 隐私 → 清除浏览数据 里。", app), None));
    if at(&c.local, "google\\chrome\\user data") {
        return browser("Chrome");
    }
    if at(&c.local, "microsoft\\edge\\user data") {
        return browser("Edge");
    }
    if at(&c.local, "bravesoftware\\brave-browser\\user data") {
        return browser("Brave");
    }
    if at(&c.roaming, "mozilla\\firefox\\profiles") || at(&c.local, "mozilla\\firefox\\profiles") {
        return browser("Firefox");
    }
    if ["nvidia\\dxcache", "nvidia\\glcache", "amd\\dxcache", "amd\\glcache", "d3dscache", "intel\\shadercache"].iter().any(|r| at(&c.local, r)) {
        return stop(note("cache", tr!("显卡的着色器缓存：让游戏加载更快，删了会自动重建（下次进游戏可能稍微卡一下）。占得太多的话，可以在显卡驱动的设置里调小“着色器缓存大小”（NVIDIA 控制面板 → 管理 3D 设置；AMD Software 里也可以重置）。"), None));
    }
    // AMD User Experience Program ("Performance Profile Client", installed with AMD Software): usage logs
    // and the packages it uploads. 13900KS test PC (2026-12-17): 648 MB, 632 MB of it sdkusage.csv,
    // last written months after AMD Software left the PC (its two hidden MSI entries stayed)
    if at(&c.local, "amd\\ppc") {
        return stop(note("cache", tr!("AMD 用户体验计划（AMD 显卡软件附带的使用情况统计）存在本地的记录文件，可能越积越大。删掉不影响显卡、驱动和 AMD 软件。"), None));
    }
    if at(&c.roaming, "apple computer\\mobilesync\\backup") || at(&c.profile, "apple\\mobilesync\\backup") {
        return stop(note("user", tr!("iPhone / iPad 的本地备份。不需要的旧备份可以在“Apple 设备”应用或 iTunes 里删除。"), None));
    }
    // containers: worth a line, and worth looking inside
    if c.onedrive.iter().any(|o| is(o)) {
        return go(note("cloud", tr!("OneDrive 同步文件夹。设成“仅联机可用”的文件不占这块硬盘（这里已经扣除）。在文件上右键选“释放空间”，可以让它只存在云端。"), None));
    }
    if is(&c.downloads) {
        return go(note("user", tr!("下载文件夹：浏览器和聊天软件下载的东西都在这里，常常攒了很多早就用完的安装包和压缩包。打开看看，用不上的删掉。"), None));
    }
    if c.user_dirs.iter().any(|d| is(d)) {
        return go(note("user", tr!("你自己的文件。占地方的话，可以把不常用的挪到其他硬盘或网盘。"), None));
    }
    if is(&c.pf) || is(&c.pf86) {
        return go(note("app", tr!("安装的软件。用不上的软件在 设置 → 应用 → 已安装的应用 里卸载。"), settings("appsfeatures", tr!("打开已安装的应用"))));
    }
    None
}

/// What a file is (only the few the notes know).
fn file_note(path: &str, c: &Ctx) -> Option<Note> {
    let p = low(path);
    let name = p.rsplit('\\').next().unwrap_or("");
    let at = |base: &str, rel: &str| !base.is_empty() && p == format!("{base}\\{rel}");
    if at(&c.sys, "hiberfil.sys") {
        return Some(note("system", tr!("休眠文件：电脑休眠时用来保存内存里的内容。不用休眠的话，用管理员身份运行 powercfg /h off 可以关掉休眠，这个文件会自动删除（“快速启动”也会一起关掉）。"), None));
    }
    if at(&c.sys, "pagefile.sys") {
        return Some(note("system", tr!("虚拟内存（页面文件）：内存不够用时 Windows 用它暂存数据。不要删，大小由 Windows 自动管理。"), None));
    }
    if at(&c.sys, "swapfile.sys") {
        return Some(note("system", tr!("Windows 的交换文件，由系统管理，不要删。"), None));
    }
    if at(&c.windir, "memory.dmp") {
        return Some(storage(tr!("上次蓝屏时保存的完整内存转储，排查蓝屏时有用。不需要的话，可以在 设置 → 系统 → 存储 → 临时文件 里删除（“系统错误内存转储文件”）。")));
    }
    if [".vhdx", ".vhd", ".avhdx", ".vmdk", ".vdi"].iter().any(|e| name.ends_with(e)) {
        return Some(note("vm", tr!("虚拟磁盘文件（WSL、Docker 或虚拟机用的）。里面删掉的东西不会让它自动变小。不要直接删：会丢掉整个虚拟系统。"), None));
    }
    if name.ends_with(".iso") {
        return Some(note("user", tr!("光盘镜像（系统安装盘、软件或游戏的安装镜像）。装完以后一般就用不上了。"), None));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_files_explorer_leaves_out() {
        // C:\hiberfil.sys on the AERO 15: Hidden | System | Archive | NotContentIndexed
        let hiberfil = 0x2 | 0x4 | 0x20 | 0x2000;
        // that PC: hidden items shown, protected system files hidden (Windows' default for the latter)
        assert_eq!(explorer_hides(hiberfil, true, false), Some(true));
        assert_eq!(explorer_hides(hiberfil, false, false), Some(true));
        assert_eq!(explorer_hides(hiberfil, true, true), None);
        // "show protected files" alone doesn't list anything hidden
        assert_eq!(explorer_hides(hiberfil, false, true), Some(true));
        assert_eq!(explorer_hides(0x2 | 0x20, false, false), Some(false));
        assert_eq!(explorer_hides(0x2 | 0x20, true, false), None);
        // a system file that isn't hidden is listed
        assert_eq!(explorer_hides(0x4 | 0x20, false, false), None);
        assert_eq!(explorer_hides(0x20, false, false), None);
    }

    fn ctx() -> Ctx {
        Ctx {
            sys: "c:".into(),
            windir: "c:\\windows".into(),
            pf: "c:\\program files".into(),
            pf86: "c:\\program files (x86)".into(),
            pdata: "c:\\programdata".into(),
            profile: "c:\\users\\me".into(),
            local: "c:\\users\\me\\appdata\\local".into(),
            roaming: "c:\\users\\me\\appdata\\roaming".into(),
            temp: vec!["c:\\users\\me\\appdata\\local\\temp".into()],
            temp_hours: 24,
            user_dirs: vec!["c:\\users\\me\\documents".into(), "c:\\users\\me\\desktop".into()],
            downloads: "c:\\users\\me\\downloads".into(),
            documents: "c:\\users\\me\\documents".into(),
            onedrive: vec!["c:\\users\\me\\onedrive".into()],
        }
    }

    #[test]
    fn temp_note_names_the_age_rule() {
        let (n, _) = dir_note("c:\\users\\me\\appdata\\local\\temp", &ctx()).unwrap();
        assert!(n.text.contains("24 小时"), "{}", n.text);
        let c = Ctx { temp_hours: 0, ..ctx() };
        let (n, _) = dir_note("c:\\windows\\temp", &c).unwrap();
        assert!(!n.text.contains("小时"), "{}", n.text);
    }

    fn kind(path: &str) -> Option<(&'static str, bool)> {
        dir_note(path, &ctx()).map(|(n, d)| (n.kind, d))
    }

    #[test]
    fn known_folders() {
        assert_eq!(kind(r"C:\Windows\WinSxS"), Some(("system", false)));
        assert_eq!(kind(r"C:\WINDOWS\SoftwareDistribution\"), Some(("clean", false)));
        assert_eq!(kind(r"C:\Windows.old"), Some(("clean", false)));
        assert_eq!(kind(r"C:\$Recycle.Bin"), Some(("clean", false)));
        assert_eq!(kind(r"D:\$RECYCLE.BIN"), Some(("clean", false)));
        assert_eq!(kind(r"D:\Games\$Recycle.Bin"), None);
        assert_eq!(kind(r"C:\Users\me\Documents\WeChat Files"), Some(("chat", false)));
        assert_eq!(kind(r"D:\Chat\WeChat Files"), Some(("chat", false)));
        assert_eq!(kind(r"D:\SteamLibrary\steamapps"), Some(("game", false)));
        assert_eq!(kind(r"C:\Users\me\Downloads"), Some(("user", true)));
        assert_eq!(kind(r"C:\Users\me\Documents"), Some(("user", true)));
        assert_eq!(kind(r"C:\Program Files"), Some(("app", true)));
        assert_eq!(kind(r"C:\Users\me\AppData\Local\Packages\CanonicalGroupLimited.Ubuntu_79rhkp1fndgsc"), Some(("vm", false)));
        assert_eq!(kind(r"C:\Users\me\AppData\Local\Temp"), Some(("clean", false)));
        assert_eq!(kind(r"C:\Users\me\OneDrive"), Some(("cloud", true)));
        assert_eq!(kind(r"C:\Users\me\AppData\Local\AMD\PPC"), Some(("cache", false)));
        assert_eq!(kind(r"C:\Users\me\Videos\Holiday"), None);
        assert_eq!(kind(r"C:\Windows\System32"), None);
    }

    #[test]
    fn known_files() {
        let c = ctx();
        assert_eq!(file_note(r"C:\hiberfil.sys", &c).map(|n| n.kind), Some("system"));
        assert_eq!(file_note(r"C:\Windows\MEMORY.DMP", &c).map(|n| n.kind), Some("clean"));
        assert_eq!(file_note(r"D:\VMs\Win11.vhdx", &c).map(|n| n.kind), Some("vm"));
        assert_eq!(file_note(r"D:\hiberfil.sys", &c).map(|n| n.kind), None);
        assert!(special_file("pagefile.sys", 0));
        assert!(!special_file("small.iso", 1 << 20));
        assert!(special_file("big.ISO", 1 << 30));
    }

    #[test]
    fn tree_paths() {
        let mut dirs = vec![Dir::new("C:", 0, false), Dir::new("Windows", 0, false), Dir::new("WinSxS", 1, false)];
        dirs[0].children = vec![1];
        dirs[1].children = vec![2];
        let t = Tree { root: "C:\\".into(), dirs, big: vec![], special: vec![] };
        assert_eq!(t.path(0), "C:\\");
        assert_eq!(t.path(2), "C:\\Windows\\WinSxS");
        assert_eq!(t.find("c:\\windows\\winsxs"), Some(2));
        assert_eq!(t.find("C:\\"), Some(0));
        assert_eq!(t.find("C:"), Some(0));
        assert_eq!(t.find("C:\\Windows\\Nope"), None);
        assert_eq!(t.find("D:\\Windows"), None);
    }

    /// Scans the system drive and prints what the page would show (read-only).
    /// `cargo test --lib live_space -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_space() {
        let d = drives();
        println!("drives: {d:?}");
        let root = d.iter().find(|x| x.system).expect("system drive").root.clone();
        let s = scan(&root, |p| println!("  {} files, {} · {}", p.files, util::fmt_size(p.bytes), p.current)).unwrap();
        println!(
            "{} files, {} dirs, {} scanned of {} used, {} denied, cloud {}, restore {:?}, {} ms",
            s.files,
            s.dirs,
            util::fmt_size(s.scanned),
            util::fmt_size(s.drive.total - s.drive.free),
            s.denied,
            util::fmt_size(s.cloud),
            s.restore_points,
            s.elapsed_ms
        );
        for n in &s.notable {
            println!("  * {:>10}  {}  [{}]", util::fmt_size(n.size), n.path, n.note.as_ref().map_or("", |x| x.kind));
        }
        for b in s.big.iter().take(10) {
            println!("  - {:>10}  {}", util::fmt_size(b.size), b.path);
        }
        let v = children(&root).unwrap();
        for i in v.items.iter().take(12) {
            println!("  {:>10}  {}{}", util::fmt_size(i.size), i.name, if i.denied { "  (incomplete)" } else { "" });
        }
    }
}
