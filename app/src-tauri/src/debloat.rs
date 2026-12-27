//! 系统精简: the apps a new Windows brings along, on a page of their own, removed with one button.
//!
//! - Only apps of the table `KNOWN`, by their exact package family, and the two classic programs
//!   Windows installs by itself, OneDrive and Copilot. What people use every day (Notepad, Photos,
//!   Calculator, the camera …) and what other things need (`storeapps::keep`, codecs) isn't in it.
//! - Removing is the 卸载软件 page's own way: `storeapps::remove` for this account's app packages,
//!   `uninstall` for the two programs. RigWise deletes no file and changes no Windows setting here.
//! - Ticked by itself is only what is known not to be in use: never opened (`Opened`), and for
//!   OneDrive also not signed in. When Windows keeps no record of opened apps, nothing is ticked.
//! - OneDrive that already holds the desktop, the documents or the pictures is not removed: files
//!   that are only in the cloud could then no longer be opened from there (`moved`).
//! - `run` needs `confirmed`, and looks everything up again with the same rules before it removes.

use std::path::Path;

use serde::Serialize;

use crate::progress::Reporter;
use crate::uninstall::Target;
use crate::util::{self, log};
use crate::{apps, i18n, storeapps, uninstall};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Bundled {
    /// "onedrive", "copilot" or the package family
    pub id: String,
    pub name: String,
    pub what: String,
    pub version: String,
    /// None when it can't be read
    pub size: Option<u64>,
    /// "go": suggested, "maybe": offered, never ticked by itself
    pub group: &'static str,
    /// None when Windows keeps no record
    pub opened: Option<bool>,
    pub on: bool,
    /// why OneDrive can't go now: "moved", "unread"; "" for everything else
    pub block: &'static str,
    /// "signed_in" (OneDrive), "games"; "" when there is nothing to say
    pub warn: &'static str,
    /// needs the administrator rights RigWise doesn't have now
    pub admin: bool,
    #[serde(skip)]
    target: Option<Target>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct DebloatScan {
    pub items: Vec<Bundled>,
    /// why the app packages couldn't be listed; "" when they could
    pub store_error: String,
    /// packages whose kind can't be read
    pub unread: usize,
    /// Windows doesn't record which apps were opened
    pub no_record: bool,
    /// the user's folders that are in OneDrive
    pub moved: Vec<String>,
    /// the Windows account is less than `NEW_DAYS` old
    pub new_account: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct Removed {
    pub id: String,
    pub name: String,
    pub ok: bool,
    pub need_admin: bool,
    pub message: String,
}

/// (package name in lower case, suggested, what it is). A name without a publisher id is Microsoft's.
/// The names are those of Windows 10 and 11 themselves; one that is wrong or gone just never matches.
const KNOWN: &[(&str, bool, &str)] = &[
    ("microsoft.copilot", true, tk!("微软的 AI 助手")),
    ("microsoft.microsoftofficehub", true, tk!("Microsoft 365 的入口和推广，不是 Office 本身")),
    ("microsoft.bingnews", true, tk!("新闻")),
    ("microsoft.bingsearch", true, tk!("在开始菜单里搜索网页")),
    ("microsoft.microsoftsolitairecollection", true, tk!("带广告的纸牌游戏")),
    ("clipchamp.clipchamp_yxz26nhyzhsrt", true, tk!("视频剪辑")),
    ("msteams", true, tk!("聊天和视频会议")),
    ("microsoftteams", true, tk!("聊天和视频会议")),
    ("microsoft.skypeapp", true, tk!("聊天和视频会议")),
    ("microsoft.outlookforwindows", true, tk!("邮件和日历")),
    ("microsoft.windowscommunicationsapps", true, tk!("邮件和日历")),
    ("7ee7776c.linkedinforwindows_w1wdnht996qgy", true, tk!("求职和职场社交")),
    ("microsoft.todos", true, tk!("待办清单")),
    ("microsoft.powerautomatedesktop", true, tk!("把重复的操作录成自动流程")),
    ("microsoft.windows.devhome", true, tk!("给开发者用的面板")),
    ("microsoft.windowsfeedbackhub", true, tk!("向微软提交意见")),
    ("microsoft.getstarted", true, tk!("Windows 使用提示")),
    ("microsoft.windowsmaps", true, tk!("地图")),
    ("microsoft.people", true, tk!("通讯录")),
    ("microsoft.549981c3f5f10", true, tk!("已经停用的语音助手")),
    ("microsoft.mixedreality.portal", true, tk!("3D 和混合现实工具")),
    ("microsoft.microsoft3dviewer", true, tk!("3D 和混合现实工具")),
    ("microsoft.print3d", true, tk!("3D 和混合现实工具")),
    ("microsoft.3dbuilder", true, tk!("3D 和混合现实工具")),
    ("microsoft.bingweather", false, tk!("天气")),
    ("microsoftwindows.client.webexperience_cw5n1h2txyewy", false, tk!("任务栏上的小组件：天气和新闻")),
    ("microsoft.yourphone", false, tk!("在电脑上看手机的通知、短信和照片")),
    ("microsoftwindows.crossdevice_cw5n1h2txyewy", false, tk!("在电脑上看手机的通知、短信和照片")),
    ("microsoft.microsoftstickynotes", false, tk!("便笺，写过的便笺会一起删掉")),
    ("microsoftcorporationii.quickassist", false, tk!("让别人远程帮你操作电脑")),
    ("microsoft.gethelp", false, tk!("微软的帮助，Windows 设置里的疑难解答也要用它")),
    ("microsoftcorporationii.microsoftfamily", false, tk!("管理孩子用电脑的时间和内容")),
    ("microsoft.zunevideo", false, tk!("播放视频")),
    ("spotifyab.spotifymusic_zpdnekdrzrea0", false, tk!("在线听音乐")),
    ("microsoft.gamingapp", false, tk!("Xbox 游戏商店和 Game Pass")),
    ("microsoft.xboxapp", false, tk!("Xbox 游戏商店和 Game Pass")),
    ("microsoft.xboxgamingoverlay", false, tk!("游戏栏：按 Win + G 截图和录屏")),
    ("microsoft.xboxgameoverlay", false, tk!("游戏栏：按 Win + G 截图和录屏")),
    ("microsoft.xbox.tcui", false, tk!("Xbox 的登录、联机和语音组件")),
    ("microsoft.xboxidentityprovider", false, tk!("Xbox 的登录、联机和语音组件")),
    ("microsoft.xboxspeechtotextoverlay", false, tk!("Xbox 的登录、联机和语音组件")),
];

/// The table's row of a package family.
fn known(family: &str) -> Option<usize> {
    let low = family.to_lowercase();
    let ms = storeapps::microsofts(&low);
    KNOWN.iter().position(|(n, ..)| if n.contains('_') { *n == low } else { ms.as_deref() == Some(*n) })
}

/// The classic programs Windows installs by itself: (id, name of the uninstall entry, what it is).
const PROGRAMS: [(&str, &str, &str); 2] = [
    ("onedrive", "OneDriveSetup.exe", tk!("微软的云盘。登录以后，它可能会把桌面、文档和图片搬进 OneDrive 文件夹")),
    ("copilot", "Microsoft Copilot", tk!("微软的 AI 助手")),
];

// ------------------------------------------------------------------ what was opened

/// Whether an entry of Windows' start list (UserAssist, 72 bytes: runs at 4, milliseconds in front
/// at 12) is the user's doing. A new account comes with entries for apps nobody opened, with runs and
/// dates (Feedback Hub 14, Sticky Notes 11, Calculator 8 …), all of exactly 30 s a run (COLORFUL
/// X870E bench, Windows 11 26300, 2026-12-24). An entry that can't be read counts as opened, and so
/// does one with a date (a FILETIME at 60) but no runs and no time: Windows writes a date only for a start.
fn by_the_user(entry: &[u8]) -> bool {
    let n = |at: usize| entry.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64);
    match (n(4), n(12)) {
        (Some(0), Some(0)) => n(64).is_some_and(|high| high != 0),
        (Some(runs), Some(front)) => front != runs * 30_000,
        _ => true,
    }
}

/// UserAssist writes its names in ROT13.
fn rot13(s: &str) -> String {
    let turn = |c: char, a: u8| ((c as u8 - a + 13) % 26 + a) as char;
    s.chars().map(|c| if c.is_ascii_lowercase() { turn(c, b'a') } else if c.is_ascii_uppercase() { turn(c, b'A') } else { c }).collect()
}

/// The programs this user opened, in lower case; None when Windows keeps no record.
struct Opened(Option<Vec<String>>);

impl Opened {
    fn read() -> Opened {
        const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer";
        let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        // 设置 → 隐私 → 常规 → "track app launches"
        let off = hkcu.open_subkey(format!(r"{EXPLORER}\Advanced")).and_then(|k| k.get_value::<u32, _>("Start_TrackProgs")).is_ok_and(|v| v == 0);
        let Ok(k) = hkcu.open_subkey(format!(r"{EXPLORER}\UserAssist\{{CEBFF5CD-ACE2-4F4F-9178-9926F41749EA}}\Count")) else { return Opened(None) };
        let all = util::key_values(&k);
        if off || all.is_empty() {
            return Opened(None);
        }
        Opened(Some(all.iter().filter(|(_, v)| by_the_user(&v.bytes)).map(|(n, _)| rot13(n).to_lowercase()).collect()))
    }

    /// Whether anything whose name fits was opened.
    fn any(&self, fits: impl Fn(&str) -> bool) -> Option<bool> {
        self.0.as_ref().map(|l| l.iter().any(|n| fits(n)))
    }

    fn app(&self, family: &str) -> Option<bool> {
        let start = format!("{}!", family.to_lowercase());
        self.any(|n| n.starts_with(&start))
    }
}

// ------------------------------------------------------------------ OneDrive

/// Whether somebody is signed in to OneDrive. Its folder alone doesn't say so: the setup already
/// enters %USERPROFILE%\OneDrive for the personal account and makes it, with a desktop.ini in it.
/// Files in it count as well, so an account that is entered some other way isn't missed.
fn signed_in(folders: &[String]) -> bool {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let account = hkcu.open_subkey(r"Software\Microsoft\OneDrive\Accounts").is_ok_and(|k| {
        util::sub_keys(&k).iter().filter_map(|n| k.open_subkey(n).ok()).any(|a| has_account(|v| a.get_value::<String, _>(v).ok()))
    });
    account || folders.iter().any(|d| in_use(Path::new(d)))
}

/// Whether an account's key names who signed in.
fn has_account(value: impl Fn(&str) -> Option<String>) -> bool {
    ["UserEmail", "cid"].iter().any(|v| value(v).is_some_and(|s| !s.trim().is_empty()))
}

/// Whether a OneDrive folder holds anything; one that can't be read counts as if it did.
fn in_use(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut d) => d.any(|e| e.map_or(true, |e| !e.file_name().eq_ignore_ascii_case("desktop.ini"))),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// The folders entered for OneDrive's accounts, signed in or not.
fn onedrive_folders() -> Vec<String> {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    let Ok(k) = hkcu.open_subkey(r"Software\Microsoft\OneDrive\Accounts") else { return vec![] };
    util::sub_keys(&k).iter().filter_map(|n| k.open_subkey(n).ok()?.get_value::<String, _>("UserFolder").ok()).filter(|d| !d.trim().is_empty()).collect()
}

/// Whether a folder is in OneDrive: below one of its folders, or by the name OneDrive gives them
/// ("OneDrive", "OneDrive - Company"), for an account it has forgotten.
fn in_onedrive(dir: &Path, folders: &[String]) -> bool {
    let low = |s: &str| format!("{}\\", s.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase());
    let d = low(&dir.to_string_lossy());
    folders.iter().any(|f| d.starts_with(&low(f))) || d.split('\\').any(|p| p == "onedrive" || p.starts_with("onedrive - "))
}

/// The user's folders that are in OneDrive; None when Windows doesn't say where one of them is.
fn moved(folders: &[String]) -> Option<Vec<String>> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath};
    let all = [
        (&FOLDERID_Desktop, tr!("桌面")),
        (&FOLDERID_Documents, tr!("文档")),
        (&FOLDERID_Pictures, tr!("图片")),
        (&FOLDERID_Music, tr!("音乐")),
        (&FOLDERID_Videos, tr!("视频")),
        (&FOLDERID_Downloads, tr!("下载")),
    ];
    let mut out = vec![];
    for (id, name) in all {
        // SAFETY: the string is Windows' own and is freed after the copy
        let dir = unsafe {
            // without a check that it exists: a deleted 音乐 folder is no reason to know nothing
            let p = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
            let s = p.to_string();
            CoTaskMemFree(Some(p.0 as *const _));
            s.ok()?
        };
        if in_onedrive(Path::new(&dir), folders) {
            out.push(name);
        }
    }
    Some(out)
}

// ------------------------------------------------------------------ the list

/// Whether an uninstall entry is the program of the table. Microsoft's Copilot for companies (winget's
/// Microsoft.Copilot) is an MSI: its entry is named by the product code, not "Microsoft Copilot".
fn is_program(id: &str, key: &str, a: &apps::InstalledApp) -> bool {
    a.key_name == key || id == "copilot" && a.msi && a.publisher == "Microsoft Corporation" && ["Copilot", "Microsoft Copilot"].contains(&a.name.as_str())
}

/// Below this age an account counts as new: the overview then points here.
const NEW_DAYS: u64 = 30;

/// By the oldest of the account's own folders: a repair install can make the profile folder anew, and
/// then a years-old account looked new.
fn new_account() -> bool {
    let Some(home) = util::known_folder(&windows::Win32::UI::Shell::FOLDERID_Profile) else { return false };
    let made = ["", "Desktop", "Documents", r"AppData\Local\Packages"].iter().filter_map(|d| home.join(d).metadata().ok()?.created().ok()).min();
    made.and_then(|t| t.elapsed().ok()).is_some_and(|age| age.as_secs() < NEW_DAYS * 86_400)
}

/// What is ticked when the page opens.
fn ticked(suggested: bool, opened: Option<bool>, block: &str, warn: &str) -> bool {
    suggested && opened == Some(false) && block.is_empty() && warn != "signed_in"
}

pub fn scan() -> Result<DebloatScan, String> {
    storeapps::own_account()?;
    let opened = Opened::read();
    let mut r = DebloatScan { no_record: opened.0.is_none(), new_account: new_account(), ..Default::default() };
    let admin = util::is_admin();
    let installed = apps::installed_apps();
    for (id, key, what) in PROGRAMS {
        let Some(a) = installed.iter().find(|a| is_program(id, key, a) && a.removable) else { continue };
        let (mut block, mut warn) = ("", "");
        let was_opened = if id == "onedrive" {
            let folders = onedrive_folders();
            match moved(&folders) {
                Some(m) if m.is_empty() => {}
                Some(m) => (block, r.moved) = ("moved", m),
                None => block = "unread",
            }
            let signed = signed_in(&folders);
            if signed {
                warn = "signed_in";
            }
            // it starts by itself, and so does its window: being signed in is what counts
            opened.0.as_ref().map(|_| signed)
        } else {
            opened.any(|n| n.contains("copilot"))
        };
        r.items.push(Bundled {
            id: id.into(),
            name: a.name.clone(),
            what: i18n::t(what),
            version: a.version.clone(),
            size: (a.size > 0).then_some(a.size),
            group: "go",
            opened: was_opened,
            on: ticked(true, was_opened, block, warn),
            block,
            warn,
            admin: a.scope != "user" && !admin,
            target: Some(Target { key_name: a.key_name.clone(), scope: a.scope.clone(), x86: a.x86 }),
        });
    }
    match storeapps::scan() {
        Ok(s) => {
            r.unread = s.unread;
            let mut found: Vec<(usize, Bundled)> = vec![];
            for a in s.apps {
                let Some(i) = known(&a.family).filter(|_| a.keep.is_empty()) else { continue };
                let (_, suggested, what) = KNOWN[i];
                let was_opened = opened.app(&a.family);
                let warn = if a.warn == "games" { "games" } else { "" };
                found.push((i, Bundled {
                    on: ticked(suggested, was_opened, "", warn),
                    id: a.family,
                    name: a.name,
                    what: i18n::t(what),
                    version: a.version,
                    size: a.size,
                    group: if suggested { "go" } else { "maybe" },
                    opened: was_opened,
                    block: "",
                    warn,
                    admin: false,
                    target: None,
                }));
            }
            found.sort_by_key(|(i, _)| *i);
            r.items.extend(found.into_iter().map(|(_, b)| b));
        }
        Err(e) => r.store_error = e,
    }
    Ok(r)
}

/// Removes the picked apps one after the other, OneDrive first. Every id gets an answer.
pub fn run(ids: &[String], confirmed: bool, rep: &Reporter) -> Result<Vec<Removed>, String> {
    if !confirmed || ids.is_empty() {
        return Err(tr!("内部错误"));
    }
    // the same rules once more: OneDrive may have moved the desktop since the page was drawn
    let now = scan()?;
    log(&format!("debloat: {} picked of {}", ids.len(), now.items.len()));
    let mut out = vec![];
    for b in now.items.iter().filter(|b| ids.contains(&b.id)) {
        let r = match &b.target {
            _ if !b.block.is_empty() => Err(tr!("{name} 现在不能移除：它还放着你的文件，或者看不出你的文件在哪里", name = b.name.clone())),
            Some(t) => uninstall::uninstall_confirmed(t, rep, &b.id),
            None => storeapps::remove(&b.id, true, &b.id, rep),
        };
        let need_admin = r.as_ref().is_err_and(|e| e == "NEED_ADMIN");
        let (ok, message) = match r {
            Ok(m) => (true, m),
            Err(_) if need_admin => (false, tr!("要用管理员身份打开机灵才能移除 {name}", name = b.name.clone())),
            Err(m) => (false, m),
        };
        rep.send(&b.id, if ok { "done" } else { "error" }, &message);
        out.push(Removed { id: b.id.clone(), name: b.name.clone(), ok, need_admin, message });
    }
    for id in ids.iter().filter(|id| !now.items.iter().any(|b| b.id == **id)) {
        let message = if now.store_error.is_empty() { tr!("找不到这个软件了，请重新扫描") } else { now.store_error.clone() };
        rep.send(id, "error", &message);
        out.push(Removed { id: id.clone(), name: String::new(), ok: false, need_admin: false, message });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table holds nothing the 卸载软件 page wouldn't remove, no codec, and nothing twice.
    #[test]
    fn table_is_safe() {
        for (i, (n, _, what)) in KNOWN.iter().enumerate() {
            let family = if n.contains('_') { n.to_string() } else { format!("{n}{}", storeapps::MICROSOFT) };
            assert_eq!(*n, n.to_lowercase(), "names are compared in lower case");
            assert_eq!(known(&family), Some(i), "{n} is in the table twice");
            assert_eq!(known(&family.to_uppercase().replace(&storeapps::MICROSOFT.to_uppercase(), storeapps::MICROSOFT)), Some(i), "{n}");
            assert_eq!(storeapps::keep(&family, false), "", "{n}");
            assert_ne!(storeapps::warn(&family), "codec", "{n}");
            assert!(!what.is_empty());
        }
        for n in ["Microsoft.WindowsStore", "Microsoft.DesktopAppInstaller", "Microsoft.WindowsNotepad", "Microsoft.Windows.Photos", "Microsoft.HEVCVideoExtension", "Microsoft.WindowsCalculator"] {
            assert_eq!(known(&format!("{n}{}", storeapps::MICROSOFT)), None, "{n}");
        }
        // somebody else's package of the same name
        assert_eq!(known("Microsoft.BingNews_abcdefgh12345"), None);
        assert_eq!(known("Clipchamp.Clipchamp_abcdefgh12345"), None);
    }

    /// Entries as they were on the COLORFUL X870E bench two and a half hours after its first sign-in.
    #[test]
    fn a_new_accounts_entries_are_not_the_users() {
        let entry = |runs: u32, front: u32| {
            let mut b = vec![0u8; 72];
            b[4..8].copy_from_slice(&runs.to_le_bytes());
            b[12..16].copy_from_slice(&front.to_le_bytes());
            b
        };
        for (runs, front) in [(14, 420_000), (11, 330_000), (8, 240_000), (5, 150_000), (2, 60_000), (0, 0)] {
            assert!(!by_the_user(&entry(runs, front)), "{runs} runs, {front} ms");
        }
        // Settings, the Store, the snipping tool, Photos (opened by another program), Feedback Hub opened once
        for (runs, front) in [(1, 12_499), (1, 48_156), (1, 4_218), (0, 1_875), (15, 423_100), (1, 0)] {
            assert!(by_the_user(&entry(runs, front)), "{runs} runs, {front} ms");
        }
        assert!(by_the_user(&[0; 8]), "an entry that can't be read");
        let mut dated = entry(0, 0);
        dated[60..68].copy_from_slice(&134_000_000_000_000_000u64.to_le_bytes());
        assert!(by_the_user(&dated), "no runs and no time, but the date of a start");
        assert_eq!(rot13("Zvpebfbsg.OvatArjf_8jrxlo3q8oojr!NccrkArjf"), "Microsoft.BingNews_8wekyb3d8bbwe!AppexNews");

        let o = Opened(Some(vec!["microsoft.bingnews_8wekyb3d8bbwe!appexnews".into()]));
        assert_eq!(o.app("Microsoft.BingNews_8wekyb3d8bbwe"), Some(true));
        assert_eq!(o.app("Microsoft.Bing_8wekyb3d8bbwe"), Some(false));
        assert_eq!(Opened(None).app("Microsoft.BingNews_8wekyb3d8bbwe"), None);
    }

    #[test]
    fn a_folder_alone_is_no_sign_in() {
        // what OneDriveSetup 25.087 leaves for an account nobody signed in to
        assert!(!has_account(|v| (v == "UserFolder").then(|| r"C:\Users\me\OneDrive".to_string())));
        assert!(!has_account(|v| (v == "UserEmail").then(String::new)));
        assert!(has_account(|v| (v == "UserEmail").then(|| "me@example.com".to_string())));
        assert!(has_account(|v| (v == "cid").then(|| "0123456789abcdef".to_string())));
        let dir = std::env::temp_dir().join(format!("rigwise-onedrive-{}", std::process::id()));
        assert!(!in_use(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("desktop.ini"), "").unwrap();
        assert!(!in_use(&dir));
        std::fs::write(dir.join("a.txt"), "").unwrap();
        assert!(in_use(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copilot_for_companies_is_found() {
        let app = |key: &str, name: &str, publisher: &str, msi: bool| apps::InstalledApp { key_name: key.into(), name: name.into(), publisher: publisher.into(), msi, ..Default::default() };
        let is = |a: apps::InstalledApp| is_program("copilot", "Microsoft Copilot", &a);
        assert!(is(app("Microsoft Copilot", "Copilot", "Microsoft Corporation", false)));
        assert!(is(app("{BB7F26B8-1246-3F56-BD9D-023AB8B286FC}", "Copilot", "Microsoft Corporation", true)));
        // somebody else's program of that name, and GitHub's
        assert!(!is(app("{BB7F26B8-1246-3F56-BD9D-023AB8B286FC}", "Copilot", "Somebody", true)));
        assert!(!is(app("GitHub.Copilot", "GitHub Copilot CLI", "GitHub, Inc.", false)));
        assert!(!is_program("onedrive", "OneDriveSetup.exe", &app("{0}", "Copilot", "Microsoft Corporation", true)));
    }

    #[test]
    fn ticked_only_when_not_in_use() {
        assert!(ticked(true, Some(false), "", ""));
        assert!(!ticked(false, Some(false), "", ""), "offered only");
        assert!(!ticked(true, Some(true), "", ""), "opened");
        assert!(!ticked(true, None, "", ""), "no record");
        assert!(!ticked(true, Some(false), "moved", ""));
        assert!(!ticked(true, Some(false), "unread", ""));
        assert!(!ticked(true, Some(false), "", "signed_in"));
    }

    #[test]
    fn folders_in_onedrive() {
        let own = vec![r"D:\Cloud\".to_string()];
        for d in [r"C:\Users\a\OneDrive\Desktop", r"C:\Users\a\onedrive - Contoso GmbH\Documents", r"D:\cloud\Pictures", r"D:\Cloud"] {
            assert!(in_onedrive(Path::new(d), &own), "{d}");
        }
        for d in [r"C:\Users\a\Desktop", r"C:\Users\OneDriveFan\Desktop", r"D:\Cloudy\Pictures", r"D:\OneDrive Backup\Music"] {
            assert!(!in_onedrive(Path::new(d), &own), "{d}");
        }
    }

    /// One call must not be enough to remove anything.
    #[test]
    fn run_refuses() {
        let rep = Reporter::silent("debloat");
        assert!(run(&["Contoso.NotThere_abcdefgh12345".into()], false, &rep).is_err());
        assert!(run(&[], true, &rep).is_err());
    }

    /// What the page gets on this PC. Reads only.
    #[test]
    #[ignore]
    fn live_debloat() {
        let t = std::time::Instant::now();
        let r = scan().expect("scan");
        println!("{} items, {} unread, no_record {}, new account {}, moved {:?}, store error {:?}, {} ms", r.items.len(), r.unread, r.no_record, r.new_account, r.moved, r.store_error, t.elapsed().as_millis());
        for b in &r.items {
            println!("[{}] {:<5} {:<34} {:<24} {:>9} opened={:?} block={} warn={} admin={}  {}", if b.on { "x" } else { " " }, b.group, b.name, b.version, b.size.map_or("?".into(), util::fmt_size), b.opened, b.block, b.warn, b.admin, b.what);
        }
        println!("OneDrive folders: {}, the user's folders in OneDrive: {:?}", onedrive_folders().len(), moved(&onedrive_folders()));
        println!("opened Store apps: {:?}", Opened::read().0.map(|l| l.into_iter().filter(|n| n.contains('!')).collect::<Vec<_>>()));
    }
}
