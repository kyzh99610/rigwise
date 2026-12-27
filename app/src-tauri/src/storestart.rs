//! Store (MSIX) apps that start with Windows, for 开机启动 (`startup.rs`). Such an app has no Run value
//! and no scheduled task: its package's manifest declares a start-up task, and Windows keeps for each
//! user whether it runs. Task Manager and Settings → Apps → Startup switch the same thing.
//!
//! Microsoft documents what the states mean (`StartupTaskState`), but not where they are kept. Read from
//! Windows.ApplicationModel.dll, which both of them use, and compared with the values on the 13900KS
//! (Windows 11 26300, 2026-12-25):
//! - One key per task, SystemAppData\<package family>\<TaskId> under the user's Software\Classes\Local
//!   Settings, made when Windows first looks at the task, at the latest when the user signs in: State
//!   (0 off, 1 switched off by the user, 2 on), UserEnabledStartupOnce, ShowNotification (DWORDs) and
//!   LastDisabledTime (QWORD, Unix seconds).
//! - Off writes State 1 and LastDisabledTime. On writes State 2 and UserEnabledStartupOnce 1, and drops
//!   ShowNotification: Windows' one-time message is for apps that switch themselves on. Nothing else
//!   happens, so writing these values is the whole switch (`switch`).
//! - State 2 doesn't yet mean that the app starts (`state_of`): one that was never opened stays off, a
//!   policy may decide for every app, and a manifest may leave the user no choice.
//!
//! The elevated app writes here with its own rights, in keys the user's programs can change: every key on
//! the way is opened on itself, so that a registry link planted there is refused (`registry::open_unlinked`).

use std::io;
use std::path::Path;

use winreg::RegKey;
use winreg::enums::*;

use crate::registry::{open_unlinked, unlinked_child, unlinked_or_new};
use crate::startup::{Hint, Item};
use crate::storeapps::{Pack, packs};
use crate::util::{self, log};

const ROOT: &str = r"HKEY_CURRENT_USER\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";
/// Packages that came with the PC's setup and wait for their first user.
const STAGED: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Appx\AppxAllUserStore\Staged";
const POLICIES: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
const CATEGORY: &str = "windows.startupTask";

// ------------------------------------------------------------------ what the manifest declares

/// One start-up task of a package.
#[derive(Clone, Debug, Default, PartialEq)]
struct Declared {
    id: String,
    /// the name Task Manager shows, maybe a reference to the app's own texts
    name: String,
    /// the program, relative to the package's folder, and what it is started with
    exe: String,
    args: String,
    /// Enabled: on until the user switches it off
    on: bool,
    /// UserConfigurable="false": the user isn't asked
    fixed: bool,
    /// ImmediateRegistration: also for an app that was never opened
    at_once: bool,
    /// a desktop program, not a UWP app
    desktop: bool,
}

struct Tag<'a> {
    /// without its namespace prefix
    name: &'a str,
    attrs: &'a str,
    closes: bool,
    /// "<x/>": opens and closes
    empty: bool,
}

impl Tag<'_> {
    /// An attribute's text, whatever its prefix ("uap10:Parameters").
    fn attr(&self, name: &str) -> Option<String> {
        let mut rest = self.attrs;
        while let Some((key, r)) = rest.split_once('=') {
            let r = r.trim_start();
            let quote = r.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let (value, r) = r[1..].split_once(quote)?;
            if key.trim().rsplit(':').next() == Some(name) {
                return Some(value.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&"));
            }
            rest = r;
        }
        None
    }

    fn yes(&self, name: &str) -> Option<bool> {
        self.attr(name).map(|v| matches!(v.trim(), "true" | "1"))
    }
}

/// The tags of an XML text, in order.
fn tags(xml: &str) -> Vec<Tag<'_>> {
    let mut out = vec![];
    let mut rest = xml;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        let skip = [("!--", "-->"), ("![CDATA[", "]]>"), ("?", "?>"), ("!", ">")].into_iter().find(|(a, _)| rest.starts_with(a));
        if let Some((_, end)) = skip {
            rest = rest.split_once(end).map_or("", |(_, r)| r);
            continue;
        }
        // a ">" inside an attribute's quotes doesn't end the tag
        let mut quote = None;
        let end = rest.char_indices().find(|&(_, c)| match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
                false
            }
            None => {
                if matches!(c, '"' | '\'') {
                    quote = Some(c);
                }
                c == '>'
            }
        });
        let Some((end, _)) = end else { break };
        let (tag, after) = (&rest[..end], &rest[end + 1..]);
        rest = after;
        let closes = tag.starts_with('/');
        let empty = tag.ends_with('/');
        let tag = tag.trim_start_matches('/').trim_end_matches('/');
        let (name, attrs) = tag.split_once(|c: char| c.is_whitespace()).unwrap_or((tag, ""));
        out.push(Tag { name: name.rsplit(':').next().unwrap_or(name), attrs, closes, empty });
    }
    out
}

/// The start-up tasks in an AppxManifest.xml. The program, and whether it is a desktop one, are what the
/// extension says, else what the application it belongs to does (Windows Terminal).
fn declared(xml: &str) -> Vec<Declared> {
    let desktop = |t: &Tag| {
        let entry = t.attr("EntryPoint").map(|e| ["windows.fulltrustapplication", "windows.partialtrustapplication"].contains(&e.to_ascii_lowercase().as_str()));
        entry.or(t.attr("RuntimeBehavior").map(|b| ["packagedclassicapp", "win32app"].contains(&b.to_ascii_lowercase().as_str())))
    };
    let mut out: Vec<Declared> = vec![];
    let (mut app, mut ext) = ((String::new(), false), None::<(String, String, bool)>);
    for t in tags(xml) {
        match (t.name, t.closes) {
            ("Application", false) => app = (t.attr("Executable").unwrap_or_default(), desktop(&t).unwrap_or(false)),
            ("Application", true) => app = Default::default(),
            ("Extension", false) if !t.empty && t.attr("Category").is_some_and(|c| c.eq_ignore_ascii_case(CATEGORY)) => {
                let own = t.attr("Executable").filter(|e| !e.is_empty());
                ext = Some((own.unwrap_or_else(|| app.0.clone()), t.attr("Parameters").unwrap_or_default(), desktop(&t).unwrap_or(app.1)));
            }
            ("Extension", true) => ext = None,
            ("StartupTask", false) => {
                let (Some((exe, args, desktop)), Some(id)) = (&ext, t.attr("TaskId").filter(|i| is_task(i))) else { continue };
                if out.iter().any(|d| d.id.eq_ignore_ascii_case(&id)) {
                    continue;
                }
                out.push(Declared {
                    id,
                    name: t.attr("DisplayName").unwrap_or_default(),
                    exe: exe.replace('/', "\\"),
                    args: args.clone(),
                    on: t.yes("Enabled").unwrap_or(false),
                    fixed: t.yes("UserConfigurable") == Some(false),
                    at_once: t.yes("ImmediateRegistration").unwrap_or(false),
                    desktop: *desktop,
                });
            }
            _ => {}
        }
    }
    out
}

/// It names a registry key here: one key, never a path.
fn is_task(id: &str) -> bool {
    !id.is_empty() && id.len() <= 255 && !id.contains(|c: char| c == '\\' || c.is_control())
}

/// The address of a text in a package's own resources, from the reference in its manifest
/// ("ms-resource:AppName"); None for a plain name.
fn resource(name: &str, full: &str, package: &str) -> Option<String> {
    let (_, r) = name.trim().split_once(':').filter(|(s, _)| s.eq_ignore_ascii_case("ms-resource"))?;
    let uri = if r.starts_with("//") {
        format!("ms-resource:{r}")
    } else if r.starts_with('/') {
        format!("ms-resource://{package}{r}")
    } else if r.contains('/') {
        format!("ms-resource://{package}/{r}")
    } else {
        format!("ms-resource://{package}/resources/{r}")
    };
    Some(format!("@{{{full}?{uri}}}"))
}

// ------------------------------------------------------------------ what Windows keeps, and what it makes of it

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Kept {
    /// None: Windows hasn't looked at this task yet
    state: Option<u32>,
    /// the user switched it on at least once
    once: bool,
    /// the app was opened (or came with the PC's setup, which Windows treats alike)
    used: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    On,
    Off,
    /// not the user's to decide: a policy's, or the app's own
    Fixed { on: bool, policy: bool },
}

impl State {
    fn on(self) -> bool {
        matches!(self, State::On | State::Fixed { on: true, .. })
    }

    /// Why there is no switch.
    fn why(self) -> Option<String> {
        match self {
            State::Fixed { policy: false, .. } => Some(tr!("这个应用不让改它的开机启动，在 Windows 的任务管理器里也改不了。")),
            State::Fixed { on: true, .. } => Some(tr!("这台电脑的管理策略规定它开机运行，在 Windows 的任务管理器里也改不了。")),
            State::Fixed { on: false, .. } => Some(tr!("这台电脑的管理策略不让它开机运行，在 Windows 的任务管理器里也改不了。")),
            _ => None,
        }
    }
}

/// What Windows' two policy values say about the start-up tasks of desktop programs, or of UWP apps:
/// Some(on) when they decide, None when the user does (2, as Windows sets it up).
fn policy(support: Option<u32>, enable: Option<u32>) -> Option<bool> {
    match (support, enable) {
        (Some(0), _) | (_, Some(0)) | (None, Some(_)) => Some(false),
        (_, Some(1)) => Some(true),
        _ => None,
    }
}

fn state_of(t: &Declared, k: &Kept, policy: Option<bool>) -> State {
    if let Some(on) = policy {
        return State::Fixed { on, policy: true };
    }
    if t.fixed {
        return State::Fixed { on: t.on, policy: false };
    }
    match k.state {
        Some(3) => State::Fixed { on: false, policy: true },
        Some(4) => State::Fixed { on: true, policy: true },
        // not looked at yet: as Windows will write it down then
        s if s.map_or(t.on && t.desktop, |s| s == 2) && (k.once || k.used || t.at_once) => State::On,
        _ => State::Off,
    }
}

/// What Windows keeps about one task of a family.
fn kept(base: &RegKey, family: &str, task: &str) -> io::Result<Kept> {
    let there = |r: io::Result<RegKey>| match r {
        Ok(k) => Ok(Some(k)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    let set = |k: &RegKey, name: &str| k.get_value::<u32, _>(name).is_ok_and(|v| v != 0);
    let Some(f) = there(unlinked_child(base, family, KEY_READ))? else { return Ok(Kept::default()) };
    let mut out = Kept { used: set(&f, "WasEverActivated"), ..Default::default() };
    if let Some(t) = there(unlinked_child(&f, task, KEY_READ))? {
        out.state = Some(t.get_value("State").unwrap_or(0));
        out.once = set(&t, "UserEnabledStartupOnce");
    }
    if !out.used {
        // a Windows that doesn't write down which apps were opened gives no reason to doubt State
        out.used = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(format!(r"{STAGED}\{family}")).is_ok() || !util::sub_keys(base).iter().any(|n| unlinked_child(base, n, KEY_READ).is_ok_and(|k| set(&k, "WasEverActivated")));
    }
    Ok(out)
}

struct Machine {
    desktop: Option<bool>,
    uwp: Option<bool>,
}

impl Machine {
    fn read() -> Machine {
        let k = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(POLICIES).ok();
        let get = |n: &str| k.as_ref().and_then(|k| k.get_value::<u32, _>(n).ok());
        Machine {
            desktop: policy(get("SupportFullTrustStartupTasks"), get("EnableFullTrustStartupTasks")),
            uwp: policy(get("SupportUwpStartupTasks"), get("EnableUwpStartupTasks")),
        }
    }

    fn says(&self, t: &Declared) -> Option<bool> {
        if t.desktop { self.desktop } else { self.uwp }
    }
}

/// The tasks declared by the manifest in a package's folder; None when it can't be read. No folder is
/// not the current one: a file planted there isn't a manifest.
fn manifest(dir: &str) -> Option<Vec<Declared>> {
    let dir = Path::new(dir);
    let bytes = std::fs::read(dir.is_absolute().then(|| dir.join("AppxManifest.xml"))?).ok()?;
    let xml = String::from_utf8_lossy(&bytes);
    Some(if xml.contains(CATEGORY) { declared(&xml) } else { vec![] })
}

// ------------------------------------------------------------------ the list

pub(crate) fn scan(out: &mut Vec<Item>, unread: &mut Vec<String>) {
    // the package API and HKEY_CURRENT_USER both answer for the account RigWise runs as
    if crate::elevation::desktop_of_another_user() {
        return unread.push(tr!("商店应用的启动项（机灵现在用的是另一个管理员账户）"));
    }
    if !list(out) {
        unread.push(tr!("商店应用的启动项"));
    }
}

/// Adds every task that could be read; false when one may be missing.
fn list(out: &mut Vec<Item>) -> bool {
    let (Ok((packs, lost)), Ok(base)) = (packs(None), open_unlinked(ROOT, KEY_READ)) else { return false };
    let mut all = lost == 0;
    let machine = Machine::read();
    for p in &packs {
        let Some(tasks) = manifest(&p.dir) else {
            // its folder is gone or on a drive that isn't there: what Windows keeps tells whether it has
            // tasks (two of 100 packages on the 13900KS have no folder, and none)
            let has = unlinked_child(&base, &p.family, KEY_READ).is_ok_and(|f| util::sub_keys(&f).iter().any(|n| unlinked_child(&f, n, KEY_READ).is_ok_and(|t| t.get_raw_value("UserEnabledStartupOnce").is_ok())));
            if has {
                log(&format!("start-up tasks: no manifest for {}", p.family));
                all = false;
            }
            continue;
        };
        for t in tasks {
            match kept(&base, &p.family, &t.id) {
                Ok(k) => out.push(item(p, &t, state_of(&t, &k, machine.says(&t)))),
                Err(e) => {
                    log(&format!("start-up tasks: {}\\{}: {e}", p.family, t.id));
                    all = false;
                }
            }
        }
    }
    all
}

fn item(p: &Pack, t: &Declared, state: State) -> Item {
    let app = p.name();
    let shown = match resource(&t.name, &p.full(), &p.id_name()) {
        Some(r) => crate::startup::indirect(&r).unwrap_or_default(),
        None => t.name.clone(),
    };
    let name = Some(shown.trim()).filter(|n| !n.is_empty()).unwrap_or(&app).to_string();
    let exe = if t.exe.is_empty() { String::new() } else { format!("\"{}\\{}\"", p.programs(), t.exe) };
    Item {
        id: format!("store:{}:{}", p.family, t.id),
        kind: "store".into(),
        program: if app.eq_ignore_ascii_case(&name) { String::new() } else { app },
        name,
        command: format!("{exe} {}", t.args).trim().to_string(),
        location: format!("{}\\{}", p.family, t.id),
        publisher: p.publisher(),
        file: None,
        crash: None,
        enabled: state.on(),
        needs_admin: false,
        start: String::new(),
        running: false,
        missing: false,
        hint: state.why().map(|text| Hint { level: "fixed".into(), text }),
        aka: vec![],
        exe: String::new(),
    }
}

// ------------------------------------------------------------------ the switch

/// Switches a task of the list ("store:<family>:<TaskId>").
pub(crate) fn set(id: &str, enable: bool) -> Result<(), String> {
    let parts = id.strip_prefix("store:").and_then(|r| r.split_once(':'));
    let (family, task) = parts.filter(|(f, t)| crate::apps::is_family(f) && is_task(t)).ok_or_else(|| tr!("内部错误"))?;
    // asked again: since the scan the app may have been updated or removed, or a policy has come
    let gone = || tr!("找不到这个软件了，请重新扫描");
    let (packs, _) = packs(Some(family))?;
    let t = packs.iter().filter_map(|p| manifest(&p.dir)).flatten().find(|t| t.id == task).ok_or_else(gone)?;
    let text = |e: io::Error| e.to_string();
    let base = open_unlinked(ROOT, KEY_READ | KEY_CREATE_SUB_KEY).map_err(text)?;
    let now = || kept(&base, family, task).map(|k| state_of(&t, &k, Machine::read().says(&t))).map_err(text);
    if let Some(why) = now()?.why() {
        return Err(why);
    }
    switch(&base, family, task, enable).map_err(text)?;
    if now()?.on() != enable {
        return Err(tr!("Windows 没有记下这次更改。请在 Windows 的“设置 → 应用 → 启动”里改"));
    }
    Ok(())
}

/// Writes what Windows itself writes when the user switches a task, below `base` (`ROOT`). State comes
/// last: a write that fails before it has changed nothing yet.
fn switch(base: &RegKey, family: &str, task: &str, enable: bool) -> io::Result<()> {
    let (f, _) = unlinked_or_new(base, family, KEY_READ | KEY_CREATE_SUB_KEY)?;
    let (k, new) = unlinked_or_new(&f, task, KEY_READ | KEY_SET_VALUE)?;
    if new {
        // Windows hasn't looked at this task yet: what it would have written then
        k.set_value("ShowNotification", &1u32)?;
        k.set_value("UserEnabledStartupOnce", &0u32)?;
    }
    if enable {
        k.set_value("UserEnabledStartupOnce", &1u32)?;
        k.set_value("State", &2u32)?;
        if k.get_value::<u32, _>("ShowNotification").is_ok_and(|v| v == 1) {
            k.delete_value("ShowNotification")?;
        }
        return Ok(());
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    k.set_value("LastDisabledTime", &now)?;
    k.set_value("State", &1u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The manifests of the four apps with a start-up task on the 13900KS (2026-12-25), cut down to what
    /// matters here.
    #[test]
    fn declared_tasks() {
        let claude = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- <desktop:Extension Category="windows.startupTask" Executable="old.exe"><desktop:StartupTask TaskId="Old" Enabled="true"/></desktop:Extension> -->
<Package xmlns:desktop="http://schemas.microsoft.com/appx/manifest/desktop/windows10"><Applications>
 <Application Id="Claude" Executable="app\Claude.exe" EntryPoint="Windows.FullTrustApplication">
  <uap:VisualElements DisplayName="Claude" Description="a > b"/>
  <Extensions><desktop:Extension Category="windows.startupTask" Executable="app\Claude.exe" EntryPoint="Windows.FullTrustApplication" uap10:Parameters="--startup">
    <desktop:StartupTask TaskId="ClaudeStartup" Enabled="false" DisplayName="Claude" />
  </desktop:Extension></Extensions></Application></Applications></Package>"#;
        let one = |id: &str, name: &str, exe: &str, args: &str| Declared { id: id.into(), name: name.into(), exe: exe.into(), args: args.into(), desktop: true, ..Default::default() };
        assert_eq!(declared(claude), [one("ClaudeStartup", "Claude", r"app\Claude.exe", "--startup")]);
        // no program of its own: the application's, and the next application's tasks aren't mixed up with it
        let terminal = r#"<Application Id="App" Executable="WindowsTerminal.exe" EntryPoint="Windows.FullTrustApplication"><Extensions><uap5:Extension Category="windows.startupTask">
            <uap5:StartupTask TaskId="StartTerminalOnLoginTask" Enabled="false" DisplayName="ms-resource:AppName" /></uap5:Extension></Extensions></Application>
            <Application Id="Two" Executable="two.exe" EntryPoint="Two.App"><uap5:Extension Category='windows.startupTask'><uap5:StartupTask TaskId='Two' Enabled='1' DisplayName='A &amp; B'/></uap5:Extension></Application>"#;
        let two = Declared { on: true, desktop: false, ..one("Two", "A & B", "two.exe", "") };
        assert_eq!(declared(terminal), [one("StartTerminalOnLoginTask", "ms-resource:AppName", "WindowsTerminal.exe", ""), two]);
        // forward slashes, and an extension of another kind
        let chatgpt = r#"<Application Id="App" Executable="app/ChatGPT.exe" EntryPoint="Windows.FullTrustApplication"><uap:Extension Category="windows.protocol"/><uap5:Extension Category="windows.startupTask" Executable="app/ChatGPT.exe" EntryPoint="Windows.FullTrustApplication">
            <uap5:StartupTask TaskId="App" Enabled="false" DisplayName="ChatGPT" /></uap5:Extension></Application>"#;
        assert_eq!(declared(chatgpt), [one("App", "ChatGPT", r"app\ChatGPT.exe", "")]);
        // its own program without a word on its kind: the application's kind
        let own = r#"<Application Executable="a.exe" uap10:RuntimeBehavior="packagedClassicApp" uap10:TrustLevel="mediumIL"><uap5:Extension Category="windows.startupTask" Executable="b.exe"><uap5:StartupTask TaskId="{0A1B}:x" DisplayName="B"/></uap5:Extension></Application>"#;
        assert_eq!(declared(own), [one("{0A1B}:x", "B", "b.exe", "")]);
        // what the user isn't asked about, and a task that is there twice
        let system = r#"<Application Executable="x.exe" EntryPoint="X.App"><uap5:Extension Category="windows.startupTask"><uap5:StartupTask TaskId="X" Enabled="true" UserConfigurable="false" ImmediateRegistration="true"/></uap5:Extension>
            <uap5:Extension Category="windows.startupTask"><uap5:StartupTask TaskId="x"/></uap5:Extension></Application>"#;
        assert_eq!(declared(system), [Declared { on: true, fixed: true, at_once: true, desktop: false, ..one("X", "", "x.exe", "") }]);
        // no folder: the current one isn't read instead
        assert!(manifest("").is_none() && manifest(r"C:\No such folder\Contoso").is_none());
        // a task outside such an extension, a name that can't be a key's, cut-off text
        for x in [r#"<uap5:StartupTask TaskId="X"/>"#, r#"<Extension Category="windows.startupTask"><StartupTask TaskId="a\b"/></Extension>"#, r#"<Extension Category="windows.startupTask"><StartupTask TaskId="X"#, "<", "<!--", ""] {
            assert_eq!(declared(x), [], "{x}");
        }
    }

    #[test]
    fn names_in_the_apps_own_texts() {
        let r = |n: &str| resource(n, "Contoso.App_1.0.0.0_x64__abcdefgh12345", "Contoso.App");
        assert_eq!((r("Claude"), r("Contoso: App"), r("")), (None, None, None));
        assert_eq!(r("ms-resource:AppName").as_deref(), Some("@{Contoso.App_1.0.0.0_x64__abcdefgh12345?ms-resource://Contoso.App/resources/AppName}"));
        assert_eq!(r("ms-resource:Res/AppName").as_deref(), Some("@{Contoso.App_1.0.0.0_x64__abcdefgh12345?ms-resource://Contoso.App/Res/AppName}"));
        assert_eq!(r("ms-resource:/Res/AppName").as_deref(), Some("@{Contoso.App_1.0.0.0_x64__abcdefgh12345?ms-resource://Contoso.App/Res/AppName}"));
        assert_eq!(r("MS-Resource://Other/Res/X").as_deref(), Some("@{Contoso.App_1.0.0.0_x64__abcdefgh12345?ms-resource://Other/Res/X}"));
    }

    /// Windows' own rules (see the module comment).
    #[test]
    fn what_windows_makes_of_it() {
        let t = Declared { desktop: true, ..Default::default() };
        let used = |state| Kept { state, once: false, used: true };
        let ask = |t: &Declared, k: Kept| state_of(t, &k, None);
        assert_eq!(ask(&t, used(Some(2))), State::On);
        for off in [Some(0), Some(1), None] {
            assert_eq!(ask(&t, used(off)), State::Off, "{off:?}");
        }
        // on, but the app was never opened: Windows doesn't start it unless the user said so or it asks to
        let never = Kept { state: Some(2), once: false, used: false };
        assert_eq!(ask(&t, never), State::Off);
        assert_eq!(ask(&t, Kept { once: true, ..never }), State::On);
        assert_eq!(ask(&Declared { at_once: true, ..t.clone() }, never), State::On);
        // not looked at yet: on for a desktop program that wants it, never for a UWP app
        assert_eq!(ask(&Declared { on: true, ..t.clone() }, used(None)), State::On);
        assert_eq!(ask(&Declared { on: true, desktop: false, ..t.clone() }, used(None)), State::Off);
        // not the user's to decide
        assert_eq!(ask(&Declared { fixed: true, on: true, ..t.clone() }, used(Some(1))), State::Fixed { on: true, policy: false });
        assert_eq!(ask(&t, used(Some(3))), State::Fixed { on: false, policy: true });
        assert_eq!(ask(&t, used(Some(4))), State::Fixed { on: true, policy: true });
        for on in [true, false] {
            let s = state_of(&t, &used(Some(2)), Some(on));
            assert!(s == State::Fixed { on, policy: true } && s.on() == on && s.why().is_some());
        }
        assert!(State::On.on() && !State::Off.on() && State::On.why().is_none());
        // as Windows is set up (1 and 2), switched off, forced on, and without these values
        assert_eq!([policy(Some(1), Some(2)), policy(Some(1), Some(0)), policy(Some(0), Some(2)), policy(Some(1), Some(1)), policy(None, None)], [None, Some(false), Some(false), Some(true), None]);
    }

    /// Values as Windows wrote them for Photos, Phone Link's helper and ChatGPT (9800X3D + RTX 4080 SUPER
    /// and 13900KS, 2026-12-25), in a made-up key.
    #[test]
    fn switching_writes_what_windows_writes() {
        let top = format!(r"Software\RigWiseStartTaskTest{}", std::process::id());
        let (base, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(&top).unwrap();
        const APP: &str = "Contoso.App_abcdefgh12345";
        let (family, _) = base.create_subkey(APP).unwrap();
        let switch = |task: &str, enable: bool| switch(&base, APP, task, enable);
        let values = |task: &str| {
            let k = family.open_subkey(task).unwrap();
            let mut v: Vec<(String, String)> = util::key_values(&k).into_iter().map(|(n, v)| (n, format!("{:?}", v.vtype))).collect();
            v.sort();
            v
        };
        let num = |task: &str, name: &str| family.open_subkey(task).unwrap().get_value::<u32, _>(name).unwrap();
        let dwords = |names: &[&str]| names.iter().map(|n| (n.to_string(), if *n == "LastDisabledTime" { "REG_QWORD" } else { "REG_DWORD" }.to_string())).collect::<Vec<_>>();
        let state = |task: &str| state_of(&Declared { id: task.into(), desktop: true, ..Default::default() }, &kept(&base, APP, task).unwrap(), None);

        // as Windows makes the key when it first looks at a task
        let (k, _) = family.create_subkey("Task").unwrap();
        for (n, v) in [("State", 0u32), ("UserEnabledStartupOnce", 0), ("ShowNotification", 1), ("Other", 7)] {
            k.set_value(n, &v).unwrap();
        }
        assert_eq!(state("Task"), State::Off);
        switch("Task", true).unwrap();
        let on = (values("Task"), num("Task", "State"), num("Task", "UserEnabledStartupOnce"), state("Task"));
        switch("Task", false).unwrap();
        let off = (values("Task"), num("Task", "State"), state("Task"));
        let at: u64 = k.get_value("LastDisabledTime").unwrap();
        switch("Task", true).unwrap();
        let again = (values("Task"), num("Task", "State"), num("Task", "Other"), state("Task"));

        // a task Windows hasn't looked at yet, and an app it keeps nothing about
        switch("New", false).unwrap();
        let new_off = (values("New"), num("New", "State"), state("New"));
        switch("New", true).unwrap();
        let new_on = (values("New"), state("New"));
        let other = "Contoso.Other_abcdefgh12345";
        super::switch(&base, other, "Task", true).unwrap();
        let other_on = state_of(&Declared::default(), &kept(&base, other, "Task").unwrap(), None);
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&top);

        assert_eq!(on, (dwords(&["Other", "State", "UserEnabledStartupOnce"]), 2, 1, State::On));
        assert_eq!(off, (dwords(&["LastDisabledTime", "Other", "State", "UserEnabledStartupOnce"]), 1, State::Off));
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        assert!((now - 60..=now).contains(&at), "{at}");
        assert_eq!(again, (dwords(&["LastDisabledTime", "Other", "State", "UserEnabledStartupOnce"]), 2, 7, State::On));
        assert_eq!(new_off, (dwords(&["LastDisabledTime", "ShowNotification", "State", "UserEnabledStartupOnce"]), 1, State::Off));
        assert_eq!(new_on, (dwords(&["LastDisabledTime", "State", "UserEnabledStartupOnce"]), State::On));
        assert_eq!(other_on, State::On);
    }

    #[test]
    fn only_tasks_of_the_list_are_switched() {
        for id in ["store:", "store:Contoso.App_abcdefgh12345", r"store:Contoso.App_abcdefgh12345:a\b", r"store:..\x_y:Task", "run:HKCU:x", "store:Contoso.NotThere_abcdefgh12345:Task"] {
            assert!(set(id, true).is_err(), "{id}");
        }
    }

    /// What the page gets on this PC, with what Windows keeps for each task. Reads only.
    #[test]
    #[ignore]
    fn live_store_start() {
        let t = std::time::Instant::now();
        let (mut v, mut unread) = (vec![], vec![]);
        scan(&mut v, &mut unread);
        println!("{} tasks in {} ms, not read: {unread:?}", v.len(), t.elapsed().as_millis());
        let m = Machine::read();
        println!("policies: desktop {:?}, UWP {:?}", m.desktop, m.uwp);
        let base = open_unlinked(ROOT, KEY_READ).expect("SystemAppData");
        for i in &v {
            let (family, task) = i.location.split_once('\\').unwrap();
            println!("{:<4} {:<24} | {:<24} | [{}] | {}\n       {:?} {}", if i.enabled { "on" } else { "off" }, i.name, i.publisher, i.program, i.command, kept(&base, family, task), i.id);
            if let Some(h) = &i.hint {
                println!("       [{}] {}", h.level, h.text);
            }
        }
    }
}
