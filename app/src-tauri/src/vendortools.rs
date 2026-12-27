//! Vendor tools that check for the newest drivers themselves: Intel Driver & Support Assistant
//! (DSA) and AMD Software (Adrenalin). NVIDIA publishes a lookup for its latest driver; Intel and
//! AMD don't (their tools ask private services), so RigWise finds their own tools and opens them,
//! and installs Intel's from the official winget source with the usual installer checks.
//! Finding and opening change nothing; `install` runs only after the user confirms.

use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use crate::apps::{self, InstalledApp};
use crate::progress::Reporter;
use crate::settings::Settings;
use crate::util::{self, log};

pub const INTEL_DSA: &str = "intel-dsa";
pub const AMD_SOFTWARE: &str = "amd-software";
/// Only opened, from the Razer card (`razer.rs`): it updates itself.
pub const RAZER_SYNAPSE: &str = "razer-synapse";

const DSA_WINGET_ID: &str = "Intel.IntelDriverAndSupportAssistant";
/// The only publisher a DSA installer may be signed by.
const DSA_SIGNER: &str = "Intel Corporation";

/// Whether a program or shortcut name is this tool.
fn is_tool(tool: &str, name: &str) -> bool {
    let n = name.to_lowercase();
    match tool {
        INTEL_DSA => n.contains("intel") && (n.contains("driver & support assistant") || n.contains("driver and support assistant")),
        AMD_SOFTWARE => {
            (n.starts_with("amd software") || n.starts_with("amd radeon software") || n.starts_with("radeon software") || n.starts_with("amd adrenalin"))
                && !n.contains("cloud")
                && !n.contains("uninstall")
        }
        RAZER_SYNAPSE => n.starts_with("razer synapse") && !n.contains("uninstall"),
        _ => false,
    }
}

/// What opens this tool: its shortcut in the all-users Start menu (only administrators can change that
/// folder), else, for AMD's, the program itself. AMD Software 26.12.1 on the G513QY laptop has none there
/// (only AMD Install Manager and AMD Bug Report Tool do), so its card offered AMD's site instead.
fn starter(tool: &str) -> Option<PathBuf> {
    let menu = PathBuf::from(util::env("ProgramData")).join(r"Microsoft\Windows\Start Menu\Programs");
    starter_in(tool, &menu, amd_program)
}

fn starter_in(tool: &str, menu: &Path, amd: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    shortcut(tool, menu).or_else(|| if tool == AMD_SOFTWARE { amd() } else { None })
}

/// AMD Software's window, in the folder its installer wrote down for the whole PC.
fn amd_program() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_ProgramFiles;
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let key = winreg::RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"SOFTWARE\AMD\CN", KEY_READ | KEY_WOW64_64KEY).ok()?;
    let dir: String = key.get_value("InstallDir").ok()?;
    program_in(&dir, "RadeonSoftware.exe", &util::known_folder(&FOLDERID_ProgramFiles)?, admins_own)
}

/// `exe` in the folder `dir` names, when that is a real file inside `program_files` that `safe` accepts.
fn program_in(dir: &str, exe: &str, program_files: &Path, safe: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let dir = Path::new(dir.trim().trim_matches('"'));
    // compared part by part: "C:\Program Files (x86)" isn't inside "C:\Program Files", and ".." could lead out again
    let mut parts = dir.components();
    let inside = program_files.components().all(|p| parts.next().is_some_and(|d| d.as_os_str().eq_ignore_ascii_case(p.as_os_str())));
    if !inside || parts.any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let p = dir.join(exe);
    (p.is_file() && safe(&p)).then_some(p)
}

/// Only administrators can change this file and the folders it is in, and none of them is a link.
fn admins_own(p: &Path) -> bool {
    let link = std::fs::symlink_metadata(p).map_or(true, |m| m.file_type().is_symlink());
    !link && util::admin_only(p) == Some(true) && p.parent().is_some_and(|d| crate::leftovers::admin_folder(&d.to_string_lossy()))
}

/// The tool's shortcut in this Start menu.
fn shortcut(tool: &str, menu: &Path) -> Option<PathBuf> {
    let mut found = Vec::new();
    find_links(menu, tool, 0, &mut found);
    // the shallowest one, then by name, so the choice is stable
    found.sort_by_key(|(depth, p)| (*depth, p.clone()));
    found.into_iter().next().map(|(_, p)| p)
}

fn find_links(dir: &Path, tool: &str, depth: usize, out: &mut Vec<(usize, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() && !ft.is_symlink() {
            if depth < 2 {
                find_links(&p, tool, depth + 1, out);
            }
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
            if p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| is_tool(tool, s)) {
                out.push((depth, p));
            }
        }
    }
}

pub struct ToolState {
    /// Listed in Apps & features (version when it has one).
    pub installed: Option<String>,
    /// It can be opened (`starter`).
    pub can_open: bool,
}

pub fn state(tool: &str, apps: &[InstalledApp]) -> ToolState {
    let installed = apps.iter().find(|a| is_tool(tool, &a.name)).map(|a| a.version.clone());
    ToolState { installed, can_open: starter(tool).is_some() }
}

/// Only Intel's tool is in the official winget source; AMD's comes from amd.com.
pub fn can_install(tool: &str) -> bool {
    tool == INTEL_DSA
}

/// Open the tool the way its Start menu entry does. Explorer starts it, so it runs with the
/// user's normal rights even when RigWise is elevated.
pub fn open(tool: &str) -> Result<(), String> {
    let target = starter(tool).ok_or_else(|| tr!("开始菜单里没找到它的快捷方式。请从开始菜单打开它，或者重新扫描"))?;
    log(&tr!("打开厂商工具：{path}", path = target.display()));
    Command::new("explorer.exe")
        .arg(&target)
        .env_remove("WEBVIEW2_USER_DATA_FOLDER")
        .creation_flags(0)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn install(tool: &str, s: &Settings, rep: &Reporter) -> Result<String, String> {
    if !can_install(tool) {
        return Err(tr!("这个工具请从厂商官网下载"));
    }
    let name = tr!("Intel 驱动与支持助理");
    if state(tool, &apps::installed_apps()).installed.is_some() {
        return Ok(tr!("{name} 已经装好了", name));
    }
    apps::install_new(&[DSA_WINGET_ID], &name, DSA_SIGNER, s, rep, tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names() {
        assert!(is_tool(INTEL_DSA, "Intel® Driver & Support Assistant"));
        assert!(is_tool(INTEL_DSA, "Intel Driver & Support Assistant"));
        assert!(is_tool(INTEL_DSA, "Intel(R) Driver and Support Assistant"));
        assert!(!is_tool(INTEL_DSA, "Intel(R) Extreme Tuning Utility"));
        assert!(!is_tool(INTEL_DSA, "Dell SupportAssist"));
        assert!(is_tool(AMD_SOFTWARE, "AMD Software"));
        assert!(is_tool(AMD_SOFTWARE, "AMD Software꞉ Adrenalin Edition"));
        assert!(is_tool(AMD_SOFTWARE, "AMD Radeon Software"));
        assert!(!is_tool(AMD_SOFTWARE, "AMD Software: Cloud Edition"));
        assert!(!is_tool(AMD_SOFTWARE, "AMD Chipset Software"));
        assert!(!is_tool(AMD_SOFTWARE, "AMD Ryzen Master"));
        assert!(is_tool(RAZER_SYNAPSE, "Razer Synapse"));
        assert!(!is_tool(RAZER_SYNAPSE, "Razer Chroma"));
    }

    #[test]
    fn shortcut_first_then_the_program() {
        let menu = std::env::temp_dir().join(format!("rigwise-start-menu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&menu);
        std::fs::create_dir_all(menu.join("AMD")).unwrap();
        let program = || Some(PathBuf::from(r"C:\Program Files\AMD\CNext\CNext\RadeonSoftware.exe"));
        // what the G513QY's Start menu has of AMD: neither of them is AMD Software
        std::fs::write(menu.join(r"AMD\AMD Install Manager.lnk"), "").unwrap();
        std::fs::write(menu.join(r"AMD\AMD Bug Report Tool.lnk"), "").unwrap();
        assert_eq!(starter_in(AMD_SOFTWARE, &menu, program), program());
        assert_eq!(starter_in(AMD_SOFTWARE, &menu, || None), None);
        // Intel's tool has its shortcut or nothing
        assert_eq!(starter_in(INTEL_DSA, &menu, || panic!("AMD's program is no way to open Intel's tool")), None);
        let lnk = menu.join(r"AMD\AMD Software꞉ Adrenalin Edition.lnk");
        std::fs::write(&lnk, "").unwrap();
        assert_eq!(starter_in(AMD_SOFTWARE, &menu, || panic!("the shortcut comes first")), Some(lnk));
        let dsa = menu.join("Intel Driver & Support Assistant.lnk");
        std::fs::write(&dsa, "").unwrap();
        assert_eq!(starter_in(INTEL_DSA, &menu, || None), Some(dsa));
        std::fs::remove_dir_all(&menu).unwrap();
    }

    #[test]
    fn program_only_from_program_files() {
        const EXE: &str = "RadeonSoftware.exe";
        let root = std::env::temp_dir().join(format!("rigwise-program-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (pf, x86) = (root.join("Program Files"), root.join("Program Files (x86)"));
        let (dir, other, empty) = (pf.join(r"AMD\CNext\CNext"), x86.join("AMD"), pf.join("Empty"));
        for d in [&dir, &other, &empty] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(dir.join(EXE), "").unwrap();
        std::fs::write(other.join(EXE), "").unwrap();
        let text = |p: &Path| p.to_string_lossy().to_string();
        let find = |d: &str| program_in(d, EXE, &pf, |_| true);
        assert_eq!(find(&text(&dir)), Some(dir.join(EXE)));
        // as AMD writes it, with a "\" at the end; Windows doesn't mind the case
        assert!(find(&format!("{}\\", text(&dir))).is_some());
        assert!(find(&text(&dir).to_uppercase()).is_some());
        // not in Program Files, although the name begins the same or the path starts there
        assert_eq!(find(&text(&other)), None);
        assert_eq!(find(&format!(r"{}\..\Program Files (x86)\AMD", text(&pf))), None);
        assert_eq!(find(""), None);
        assert_eq!(find(r"AMD\CNext\CNext"), None);
        // no such file, no such folder, a folder of that name
        assert_eq!(find(&text(&empty)), None);
        assert_eq!(find(&text(&pf.join("Gone"))), None);
        std::fs::create_dir(empty.join(EXE)).unwrap();
        assert_eq!(find(&text(&empty)), None);
        // a file that others can change: refused by the check, and the real check refuses the temp folder
        assert_eq!(program_in(&text(&dir), EXE, &pf, |_| false), None);
        assert!(!admins_own(&dir.join(EXE)));
        assert!(admins_own(Path::new(&format!(r"{}\System32\msiexec.exe", util::windir()))));
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Opens Intel's tool (what the 打开 button does).
    #[test]
    #[ignore]
    fn live_open_dsa() {
        println!("{:?}", open(INTEL_DSA));
    }

    /// Read-only: what this PC has.
    #[test]
    #[ignore]
    fn live_vendor_tools() {
        let apps = apps::installed_apps();
        for t in [INTEL_DSA, AMD_SOFTWARE] {
            let s = state(t, &apps);
            println!("{t}: installed={:?} can_open={} starter={:?}", s.installed, s.can_open, starter(t));
        }
    }
}
