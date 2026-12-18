//! Vendor tools that check for the newest drivers themselves: Intel Driver & Support Assistant
//! (DSA) and AMD Software (Adrenalin). NVIDIA publishes a lookup for its latest driver; Intel and
//! AMD don't (their tools ask private services), so RigWise finds their own tools and opens them,
//! and installs Intel's from the official winget source with the usual installer checks.
//! Finding and opening change nothing; `install` runs only after the user confirms.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::apps::{self, InstalledApp};
use crate::progress::Reporter;
use crate::settings::Settings;
use crate::util::{self, log};

pub const INTEL_DSA: &str = "intel-dsa";
pub const AMD_SOFTWARE: &str = "amd-software";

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
        _ => false,
    }
}

/// The tool's shortcut in the all-users Start menu (only administrators can change that folder).
fn shortcut(tool: &str) -> Option<PathBuf> {
    let root = PathBuf::from(util::env("ProgramData")).join(r"Microsoft\Windows\Start Menu\Programs");
    let mut found = Vec::new();
    find_links(&root, tool, 0, &mut found);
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
    /// It can be opened from its Start menu shortcut.
    pub can_open: bool,
}

pub fn state(tool: &str, apps: &[InstalledApp]) -> ToolState {
    let installed = apps.iter().find(|a| is_tool(tool, &a.name)).map(|a| a.version.clone());
    ToolState { installed, can_open: shortcut(tool).is_some() }
}

/// Only Intel's tool is in the official winget source; AMD's comes from amd.com.
pub fn can_install(tool: &str) -> bool {
    tool == INTEL_DSA
}

/// Open the tool the way its Start menu entry does. Explorer starts it, so it runs with the
/// user's normal rights even when RigWise is elevated.
pub fn open(tool: &str) -> Result<(), String> {
    let lnk = shortcut(tool).ok_or_else(|| tr!("开始菜单里没找到它的快捷方式。请从开始菜单打开它，或者重新扫描"))?;
    log(&tr!("打开厂商工具：{path}", path = lnk.display()));
    Command::new("explorer.exe")
        .arg(&lnk)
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
            println!("{t}: installed={:?} shortcut={:?}", s.installed, shortcut(t));
        }
    }
}
