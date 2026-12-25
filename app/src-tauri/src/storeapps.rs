//! 商店应用 on the 卸载软件 page: the app packages (MSIX) of the signed-in user, from the Store or
//! brought by Windows itself, which have no uninstall entry and so aren't in the installed list.
//!
//! - Listed through Windows' package API (`PackageManager`), for this account only, and removed for
//!   this account only. Provisioned copies, which Windows installs for every new account, stay: the
//!   page says so.
//! - Removing has no window of its own to cancel in, so `remove` refuses without `confirmed`, looks
//!   the package up again, applies the same rules as the list and checks afterwards that it is gone.
//! - Not listed, only counted: system packages, frameworks, the Windows App SDK's runtime, resource and
//!   optional packages (they come and go with an app), and packages with an external location, which
//!   belong to a classic program that is in the other list (Edge registers one for its folder in
//!   Program Files (x86)).
//! - Listed without 卸载: what Windows itself refuses to remove (the list PowerShell's NonRemovable
//!   asks), and what Windows would remove although other things need it (`keep`): the Store, winget.

use std::time::{Duration, Instant};

use serde::Serialize;
use windows::ApplicationModel::{Package, PackageSignatureKind};
use windows::Management::Deployment::{PackageManager, RemovalOptions};
use windows::core::HSTRING;

use crate::progress::Reporter;
use crate::util::{self, log};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct StoreApp {
    /// "Microsoft.WindowsCalculator_8wekyb3d8bbwe": the same for every version
    pub family: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub install_date: String,
    /// its program files; None when the folder can't be read
    pub size: Option<u64>,
    /// why there is no 卸载: "store", "winget", "security", "windows"; "" when there is one
    pub keep: &'static str,
    /// what stops working without it: "codec", "games"; "" when nothing else needs it
    pub warn: &'static str,
    /// signed by the Store, so it can be installed again from there
    pub from_store: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct StoreScan {
    pub apps: Vec<StoreApp>,
    /// packages that aren't listed (see the module comment)
    pub parts: usize,
    /// packages Windows names but whose kind can't be read: neither listed nor judged
    pub unread: usize,
}

/// What decides whether a package is an app of the list.
#[derive(Clone, Copy, Debug, Default)]
struct Kind {
    system: bool,
    framework: bool,
    resource: bool,
    bundle: bool,
    optional: bool,
    external: bool,
    runtime: bool,
}

impl Kind {
    fn of(p: &Package) -> windows::core::Result<Kind> {
        Ok(Kind {
            system: p.SignatureKind()? == PackageSignatureKind::System,
            framework: p.IsFramework()?,
            resource: p.IsResourcePackage()?,
            bundle: p.IsBundle()?,
            optional: p.IsOptional()?,
            // only since Windows 10 2004, the first with such packages
            external: p.EffectiveExternalPath().is_ok_and(|d| !d.is_empty()),
            runtime: app_runtime(&p.Id()?.FamilyName()?.to_string()),
        })
    }

    fn app(&self) -> bool {
        !(self.system || self.framework || self.resource || self.bundle || self.optional || self.external || self.runtime)
    }
}

/// The publisher id of Microsoft's Store apps: a name alone could be anybody's.
pub(crate) const MICROSOFT: &str = "_8wekyb3d8bbwe";

/// The lower-case name of a package of Microsoft's.
pub(crate) fn microsofts(family: &str) -> Option<String> {
    family.strip_suffix(MICROSOFT).map(str::to_lowercase)
}

/// The Windows App SDK's runtime, which other programs run on. Only one of its packages is marked as
/// a framework; the others (Main, Singleton, DDLM) looked like apps: WinAppRuntime.Main.1.8 was listed
/// with 卸载 on the 13900KS (2026-12-24).
fn app_runtime(family: &str) -> bool {
    microsofts(family).is_some_and(|n| n.contains("winappruntime") || n.contains("windowsappruntime"))
}

/// Why an app stays. Windows' own list covers winget (App Installer) and Windows Security, but not the
/// Store, its purchase window and winget's index (Windows 11 26300, 2026-12-24).
pub(crate) fn keep(family: &str, blocked: bool) -> &'static str {
    match microsofts(family).as_deref() {
        Some("microsoft.windowsstore" | "microsoft.storepurchaseapp") => "store",
        Some("microsoft.desktopappinstaller" | "microsoft.winget.source") => "winget",
        Some("microsoft.sechealthui") => "security",
        // compatibility fixes, display languages and handwriting: parts of Windows without a window
        Some(n) if n == "microsoft.applicationcompatibilityenhancements" || n.starts_with("microsoft.languageexperiencepack") || n.starts_with("microsoft.ink.handwriting") => "windows",
        _ if blocked => "windows",
        _ => "",
    }
}

/// What the confirm dialog warns of.
pub(crate) fn warn(family: &str) -> &'static str {
    let Some(n) = microsofts(family) else { return "" };
    if ["videoextension", "imageextension", "mediaextension"].iter().any(|x| n.contains(x)) {
        "codec"
    } else if n.starts_with("microsoft.xbox") || n.starts_with("microsoft.gaming") {
        "games"
    } else {
        ""
    }
}

/// Whether Windows itself refuses to uninstall a package family, from the list PowerShell's
/// Get-AppxPackage shows as NonRemovable. The function isn't documented, so it may be missing: then
/// nothing is known (None), `keep` still holds what matters and Windows refuses the rest itself.
fn blocklist() -> impl Fn(&str) -> Option<bool> {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    use windows::core::{HRESULT, PCWSTR, s, w};
    type Ask = unsafe extern "system" fn(PCWSTR, *mut i32) -> HRESULT;
    // SAFETY: the signature is the one PowerShell's own module declares
    let ask: Option<Ask> = unsafe {
        LoadLibraryExW(w!("appxalluserstore.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .ok()
            .and_then(|lib| GetProcAddress(lib, s!("IsPackageFamilyInUninstallBlocklist")))
            .map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, Ask>(f))
    };
    move |family| {
        let mut on = 0i32;
        let name = HSTRING::from(family);
        unsafe { ask?(PCWSTR(name.as_ptr()), &mut on) }.is_ok().then_some(on != 0)
    }
}

/// The size of an app's folder; None when it can't be opened or nothing in it can be read.
fn folder_size(dir: &str) -> Option<u64> {
    let (size, files) = util::dir_size(std::path::Path::new(dir));
    (files > 0).then_some(size)
}

/// A package's install time (100 ns since 1601, UTC) as this PC's date.
fn local_date(t: i64) -> Option<String> {
    let at = chrono::DateTime::from_timestamp(t / 10_000_000 - 11_644_473_600, 0)?;
    (t > 0).then(|| at.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
}

/// A name Windows can't resolve comes back empty or as it stands in the manifest.
fn shown(s: windows::core::Result<HSTRING>) -> Option<String> {
    s.map(|s| s.to_string().trim().to_string()).ok().filter(|s| !s.is_empty() && !s.starts_with("ms-resource:"))
}

fn describe(p: &Package, blocked: impl Fn(&str) -> Option<bool>) -> windows::core::Result<StoreApp> {
    let id = p.Id()?;
    let family = id.FamilyName()?.to_string();
    let v = id.Version()?;
    Ok(StoreApp {
        name: shown(p.DisplayName()).unwrap_or(id.Name()?.to_string()),
        publisher: shown(p.PublisherDisplayName()).unwrap_or_default(),
        version: format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision),
        install_date: p.InstalledDate().ok().and_then(|d| local_date(d.UniversalTime)).unwrap_or_default(),
        size: None,
        keep: keep(&family, blocked(&family).unwrap_or(false)),
        warn: warn(&family),
        from_store: p.SignatureKind()? == PackageSignatureKind::Store,
        family,
    })
}

fn win_err(e: windows::core::Error) -> String {
    log(&format!("packages: {e}"));
    tr!("Windows 返回错误 {code}", code = format!("0x{:08X}", e.code().0))
}

/// Windows' package API answers for the account RigWise runs as. A standard user who typed an
/// administrator's password runs it as that administrator: their apps would be the wrong ones.
pub(crate) fn own_account() -> Result<(), String> {
    if crate::elevation::desktop_of_another_user() {
        return Err(tr!("机灵现在用的是另一个管理员账户，看不到你自己账户里的商店应用。请直接打开机灵，在 Windows 问要不要用管理员身份时点“否”，再来这里卸载"));
    }
    Ok(())
}

/// A package of this account, for the start-up tasks its manifest declares (`storestart.rs`).
pub(crate) struct Pack {
    pub family: String,
    /// where its manifest is; "" when Windows names no folder
    pub dir: String,
    package: Package,
}

impl Pack {
    fn id(&self, f: impl Fn(&windows::ApplicationModel::PackageId) -> windows::core::Result<HSTRING>) -> String {
        self.package.Id().and_then(|i| f(&i)).map(|s| s.to_string()).unwrap_or_default()
    }
    pub(crate) fn id_name(&self) -> String {
        self.id(|i| i.Name())
    }
    pub(crate) fn full(&self) -> String {
        self.id(|i| i.FullName())
    }
    pub(crate) fn name(&self) -> String {
        shown(self.package.DisplayName()).unwrap_or_else(|| self.id_name())
    }
    pub(crate) fn publisher(&self) -> String {
        shown(self.package.PublisherDisplayName()).unwrap_or_default()
    }
    /// The folder of its programs: outside the package for one with an external location.
    pub(crate) fn programs(&self) -> String {
        self.package.EffectiveExternalPath().map(|d| d.to_string()).ok().filter(|d| !d.is_empty()).unwrap_or_else(|| self.dir.clone())
    }
}

/// The packages of this account that may bring programs (Windows' own too), all or one family's, and
/// how many more Windows names without saying what they are.
pub(crate) fn packs(family: Option<&str>) -> Result<(Vec<Pack>, usize), String> {
    let pm = PackageManager::new().map_err(win_err)?;
    let all = match family {
        Some(f) => pm.FindPackagesByUserSecurityIdPackageFamilyName(&HSTRING::new(), &HSTRING::from(f)),
        None => pm.FindPackagesByUserSecurityId(&HSTRING::new()),
    };
    let (mut out, mut unread) = (vec![], 0);
    for package in all.map_err(win_err)? {
        let family = package.Id().and_then(|i| i.FamilyName()).map(|f| f.to_string());
        match (Kind::of(&package), family) {
            (Ok(k), _) if k.framework || k.resource || k.bundle => {}
            (Ok(_), Ok(family)) => out.push(Pack { family, dir: package.InstalledPath().map(|d| d.to_string()).unwrap_or_default(), package }),
            _ => unread += 1,
        }
    }
    Ok((out, unread))
}

pub fn scan() -> Result<StoreScan, String> {
    own_account()?;
    let pm = PackageManager::new().map_err(win_err)?;
    // "" = the account this process runs as, which needs no administrator rights
    let all = pm.FindPackagesByUserSecurityId(&HSTRING::new()).map_err(win_err)?;
    let blocked = blocklist();
    let mut r = StoreScan::default();
    let mut dirs = vec![];
    for p in all {
        let found = Kind::of(&p).and_then(|k| if k.app() { describe(&p, &blocked).map(Some) } else { Ok(None) });
        match found {
            Ok(Some(a)) => {
                dirs.push(p.InstalledPath().map(|d| d.to_string()).unwrap_or_default());
                r.apps.push(a);
            }
            Ok(None) => r.parts += 1,
            Err(e) => {
                log(&format!("package {}: {e}", p.Id().and_then(|i| i.FullName()).unwrap_or_default()));
                r.unread += 1;
            }
        }
    }
    // a few hundred small reads per app: side by side, on four threads
    let next = std::sync::atomic::AtomicUsize::new(0);
    let sizes: Vec<(usize, Option<u64>)> = std::thread::scope(|s| {
        let work = || {
            let mut out = vec![];
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(d) = dirs.get(i) else { return out };
                out.push((i, folder_size(d)));
            }
        };
        let threads: Vec<_> = (0..4).map(|_| s.spawn(work)).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap_or_default()).collect()
    });
    for (i, size) in sizes {
        r.apps[i].size = size;
    }
    r.apps.sort_by_key(|a| a.name.to_lowercase());
    Ok(r)
}

/// The app of this family, and its full package name; None when this account doesn't have it.
fn find(pm: &PackageManager, family: &str) -> Result<Option<(StoreApp, HSTRING)>, String> {
    let found = pm.FindPackagesByUserSecurityIdPackageFamilyName(&HSTRING::new(), &HSTRING::from(family)).map_err(win_err)?;
    for p in found {
        if Kind::of(&p).map_err(win_err)?.app() {
            let a = describe(&p, blocklist()).map_err(win_err)?;
            return Ok(Some((a, p.Id().and_then(|i| i.FullName()).map_err(win_err)?)));
        }
    }
    Ok(None)
}

/// How long Windows gets: it needs seconds, a big game a little longer.
const WAIT: Duration = Duration::from_secs(5 * 60);

/// Removes one app for this account, with its data, and says how that went.
pub fn remove(family: &str, confirmed: bool, item: &str, rep: &Reporter) -> Result<String, String> {
    if !confirmed || !crate::apps::is_family(family) {
        return Err(tr!("内部错误"));
    }
    own_account()?;
    let pm = PackageManager::new().map_err(win_err)?;
    let (app, full) = find(&pm, family)?.ok_or_else(|| tr!("找不到这个软件了，请重新扫描"))?;
    let name = app.name.clone();
    if !app.keep.is_empty() {
        return Err(tr!("{name} 不能在这里卸载", name));
    }
    log(&tr!("卸载 {name}：{exe} {args}", name, exe = "RemovePackage", args = full.to_string()));
    rep.send(item, "install", &tr!("Windows 正在卸载 {name}", name));
    let op = pm.RemovePackageWithOptionsAsync(&full, RemovalOptions::None).map_err(win_err)?;
    let start = Instant::now();
    // AsyncStatus: 0 = still going, 1 = completed, 2 = cancelled, 3 = failed
    while op.Status().map_err(win_err)?.0 == 0 {
        if start.elapsed() > WAIT {
            log(&format!("RemovePackage {full}: no answer after {} s", WAIT.as_secs()));
            return Err(tr!("等了 {n} 分钟，Windows 还没卸完 {name}。过一会儿再重新扫描看看", n = WAIT.as_secs() / 60, name));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // a failed removal has its reason in the result as well
    let (code, text) = match op.GetResults() {
        Ok(r) => (r.ExtendedErrorCode().map(|c| c.0 as u32).unwrap_or(0), r.ErrorText().map(|t| t.to_string()).unwrap_or_default()),
        Err(e) => (e.code().0 as u32, e.message()),
    };
    let left = find(&pm, family)?.is_some();
    let r = outcome(&name, left, code, util::is_admin());
    log(&tr!("卸载 {name}：{msg}（返回 {code}）", name, msg = r.clone().unwrap_or_else(|e| e), code = format!("0x{code:08X} {}", text.split_whitespace().collect::<Vec<_>>().join(" ")).trim().to_string()));
    r
}

/// The app is judged by whether it is still there, Windows' code only says why.
fn outcome(name: &str, left: bool, code: u32, admin: bool) -> Result<String, String> {
    if !left {
        return Ok(tr!("{name} 已经卸载", name));
    }
    Err(match code {
        // ERROR_PACKAGED_SERVICE_REQUIRES_ADMIN_PRIVILEGES: it brings a service
        0x80073D28 if !admin => "NEED_ADMIN".into(),
        // ERROR_NOT_SUPPORTED: "This app is part of Windows and cannot be uninstalled"
        0x80070032 => tr!("Windows 不让卸载 {name}：它是系统的一部分", name),
        // ERROR_PACKAGES_IN_USE
        0x80073D02 => tr!("{name} 没卸掉：它的程序还在运行。关掉它再试一次", name),
        0 => tr!("Windows 说卸载完成了，但 {name} 还在。重新扫描后再试一次", name),
        c => tr!("{name} 没卸掉：Windows 返回错误 {code}", name, code = format!("0x{c:08X}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only apps of their own are listed, whatever else a package may be.
    #[test]
    fn only_apps_are_listed() {
        assert!(Kind::default().app());
        let one = |f: fn(&mut Kind)| {
            let mut k = Kind::default();
            f(&mut k);
            k.app()
        };
        assert!(!one(|k| k.system = true));
        assert!(!one(|k| k.framework = true));
        assert!(!one(|k| k.resource = true));
        assert!(!one(|k| k.bundle = true));
        assert!(!one(|k| k.optional = true));
        assert!(!one(|k| k.external = true));
        assert!(!one(|k| k.runtime = true));
        for n in ["MicrosoftCorporationII.WinAppRuntime.Main.1.8", "MicrosoftCorporationII.WinAppRuntime.Singleton", "Microsoft.WinAppRuntime.DDLM.8000.994.2142.0-x6"] {
            assert!(app_runtime(&format!("{n}{MICROSOFT}")), "{n}");
        }
        assert!(!app_runtime(&format!("Microsoft.WindowsNotepad{MICROSOFT}")));
        assert!(!app_runtime("Contoso.WinAppRuntime.Main_abcdefgh12345"));
    }

    /// Family names and Windows' answers as on the COLORFUL X870E bench (Windows 11 26300, 2026-12-24).
    #[test]
    fn what_stays_and_what_warns() {
        let ms = |n: &str| format!("{n}{MICROSOFT}");
        // Windows' list doesn't hold these, and would let them go
        for (n, why) in [
            ("Microsoft.WindowsStore", "store"),
            ("Microsoft.StorePurchaseApp", "store"),
            ("Microsoft.Winget.Source", "winget"),
            ("Microsoft.ApplicationCompatibilityEnhancements", "windows"),
            ("Microsoft.Ink.Handwriting.Main.en-US.1.0.1", "windows"),
            ("Microsoft.LanguageExperiencePackzh-CN", "windows"),
        ] {
            assert_eq!(keep(&ms(n), false), why, "{n}");
        }
        // these two are on it, and stay when it can't be asked
        for blocked in [false, true] {
            assert_eq!(keep(&ms("Microsoft.DesktopAppInstaller"), blocked), "winget");
            assert_eq!(keep(&ms("Microsoft.SecHealthUI"), blocked), "security");
        }
        // what a company's policy adds to the list
        assert_eq!(keep("Contoso.Portal_abcdefgh12345", true), "windows");
        for n in ["Microsoft.WindowsCalculator", "Microsoft.BingNews", "Microsoft.ZuneMusic", "Microsoft.HEVCVideoExtension", "Microsoft.GamingApp"] {
            assert_eq!(keep(&ms(n), false), "", "{n}");
        }
        // somebody else's package of the same name is an app like any other
        assert_eq!(keep("Microsoft.WindowsStore_abcdefgh12345", false), "");
        assert_eq!(warn("Microsoft.HEVCVideoExtension_abcdefgh12345"), "");

        for n in ["AV1VideoExtension", "AVCEncoderVideoExtension", "HEIFImageExtension", "HEVCVideoExtension", "MPEG2VideoExtension", "RawImageExtension", "VP9VideoExtensions", "WebMediaExtensions", "WebpImageExtension"] {
            assert_eq!(warn(&ms(&format!("Microsoft.{n}"))), "codec", "{n}");
        }
        for n in ["GamingApp", "Xbox.TCUI", "XboxGamingOverlay", "XboxIdentityProvider", "XboxSpeechToTextOverlay", "GamingServices"] {
            assert_eq!(warn(&ms(&format!("Microsoft.{n}"))), "games", "{n}");
        }
        assert_eq!(warn(&ms("Microsoft.WindowsCalculator")), "");
    }

    #[test]
    fn removal_is_judged_by_what_is_left() {
        assert!(outcome("X", false, 0, false).is_ok());
        // gone all the same (somebody removed it meanwhile)
        assert!(outcome("X", false, 0x80073CF1, false).is_ok());
        assert_eq!(outcome("X", true, 0x80073D28, false), Err("NEED_ADMIN".into()));
        assert_ne!(outcome("X", true, 0x80073D28, true), Err("NEED_ADMIN".into()));
        assert!(outcome("X", true, 0x80073CFA, true).unwrap_err().contains("0x80073CFA"));
        assert!(outcome("X", true, 0, true).is_err());
    }

    /// One call must not be enough to remove an app, and what stays is refused by the backend too.
    #[test]
    fn remove_refuses() {
        let rep = Reporter::silent("uninstall");
        assert!(remove("Contoso.NotThere_abcdefgh12345", false, "x", &rep).is_err());
        assert!(remove("not a family", true, "x", &rep).is_err());
        assert!(remove("Contoso.NotThere_abcdefgh12345", true, "x", &rep).is_err());
    }

    /// What the page gets on this PC. Reads only.
    #[test]
    #[ignore]
    fn live_store_apps() {
        let t = Instant::now();
        let r = scan().expect("scan");
        println!("{} apps, {} parts, {} unread, {} ms", r.apps.len(), r.parts, r.unread, t.elapsed().as_millis());
        for a in &r.apps {
            println!("{:<44} {:<24} {:<18} {} {:>9} keep={:<8} warn={:<6} store={}", a.name, a.publisher, a.version, a.install_date, a.size.map_or("?".into(), util::fmt_size), a.keep, a.warn, a.from_store);
        }
        let ask = blocklist();
        println!("Windows' list: Store {:?}, App Installer {:?}, Windows Security {:?}", ask(&format!("Microsoft.WindowsStore{MICROSOFT}")), ask(&format!("Microsoft.DesktopAppInstaller{MICROSOFT}")), ask(&format!("Microsoft.SecHealthUI{MICROSOFT}")));
        assert!(!r.apps.is_empty());
    }
}
