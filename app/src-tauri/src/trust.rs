//! Extra checks against poisoned official downloads. When a vendor's site is hacked, the poisoned
//! installer can still match the winget manifest (the manifest was made from the poisoned file),
//! so the SHA-256 check alone doesn't catch it. Two more checks:
//!
//! 1. Same publisher: a new installer must be signed by a publisher that signed the installed
//!    program's own files, or the installer RigWise installed last time. Unsigned, or signed by
//!    someone else, is refused, unless the maker itself published that change of name (`RENAMES`).
//! 2. Waiting time (setting `release_wait`, on by default): a version must have been in Microsoft's
//!    winget catalogue for `Settings::min_release_age_days` days, because poisoned releases are usually found and pulled
//!    within hours or days. The age is the date the version was added to microsoft/winget-pkgs
//!    (GitHub API, cached); if that can't be read, the date a scan on this PC first offered it.
//!
//! The user can approve one exact installer (by SHA-256) or one version from the result list.
//!
//! Two gaps are the user's decision as well, since nothing on the PC can close them: an installer
//! that Defender couldn't scan while no other antivirus is on (`scanned`, approved per file), and one
//! whose maker no signature names while the installed copy gives nothing to compare with (approved per
//! program: most small free tools never sign anything).
//!
//! The records that decide what may be installed live in `util::trust_dir()` (admin-only folder
//! when elevated); the date cache is plain data in the user's data folder.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use winreg::enums::*;
use winreg::RegKey;

use crate::apps::{AppUpdate, InstalledApp, ItemAction, ItemResult};
use crate::util;
use crate::verify::{self, ScanInfo, ScanState, SigState};
use crate::Reporter;

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Trust {
    /// package id (lower case) → signer of the last installer RigWise installed for it
    publishers: BTreeMap<String, Publisher>,
    /// installers the user approved although the publisher changed: "id|sha256"
    allow_signer: Vec<String>,
    /// versions the user chose to install before the waiting time was over: "id|version"
    allow_new: Vec<String>,
    /// installers the user approved although no antivirus had looked at them: "id|sha256"
    allow_unscanned: Vec<String>,
    /// programs the user trusts although no signature names their maker: "id|" + ANY_VERSION
    allow_unsigned: Vec<String>,
}

/// What an "unsigned" approval is for: every version of the program, until a signed one is installed.
pub const ANY_VERSION: &str = "any";

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
struct Publisher {
    signer: String,
    version: String,
    date: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Dates {
    /// "id|version" → when it was added to microsoft/winget-pkgs (RFC 3339)
    catalog: BTreeMap<String, String>,
    /// "id|version" → when a scan on this PC first offered it (RFC 3339)
    first_seen: BTreeMap<String, String>,
}

static LOCK: Mutex<()> = Mutex::new(());

fn trust_file() -> PathBuf {
    util::trust_dir().join("install-trust.json")
}

fn dates_file() -> PathBuf {
    util::data_dir().join("release-dates.json")
}

fn load<T: for<'de> Deserialize<'de> + Default>(p: &Path) -> T {
    fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save<T: Serialize>(p: &Path, v: &T) {
    if let Ok(s) = serde_json::to_string_pretty(v) {
        let _ = util::write_atomic(p, s);
    }
}

fn key(id: &str, v: &str) -> String {
    format!("{}|{}", id.to_lowercase(), v)
}

// ------------------------------------------------------------------ same publisher

/// Legal-form words dropped when comparing publisher names ("Google LLC" = "Google Inc.").
const SUFFIXES: &[&str] = &[
    "inc", "incorporated", "llc", "ltd", "limited", "corp", "corporation", "co", "company", "gmbh", "ag", "sa", "sarl", "sas",
    "bv", "nv", "oy", "ab", "as", "aps", "kk", "pty", "plc", "srl", "spa", "sl", "sro", "kft", "lp", "llp", "有限公司", "株式会社", // i18n-ignore
];

pub fn normalize_signer(s: &str) -> String {
    let lower = s.to_lowercase().replace('.', "");
    let mut words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    while words.len() > 1 && words.last().is_some_and(|w| SUFFIXES.contains(w)) {
        words.pop();
    }
    words.join(" ")
}

pub fn same_publisher(a: &str, b: &str) -> bool {
    let (a, b) = (normalize_signer(a), normalize_signer(b));
    !a.is_empty() && a == b
}

#[derive(Debug, PartialEq)]
pub enum SignerCheck {
    /// Nothing to compare with: the installed copy isn't signed and there is no earlier record.
    NoReference,
    /// Signed by this known publisher.
    Same(String),
    /// Not signed by any known publisher. `actual` is empty when there is no valid signature.
    Changed { expected: Vec<String>, actual: String },
}

pub fn compare(expected: &[String], state: &SigState, signer: &str) -> SignerCheck {
    if expected.is_empty() {
        return SignerCheck::NoReference;
    }
    if *state == SigState::Valid {
        if let Some(e) = expected.iter().find(|e| same_publisher(e, signer)) {
            return SignerCheck::Same(e.clone());
        }
    }
    let actual = if *state == SigState::Valid { signer.to_string() } else { String::new() };
    SignerCheck::Changed { expected: expected.to_vec(), actual }
}

/// A publisher whose signing name changed, as the maker itself published. Checked by hand, one entry per
/// change: only these old names to exactly this new name, only for these packages.
struct Rename {
    /// winget ids that start with this (case ignored)
    ids: &'static str,
    /// the names the maker signed with before
    from: &'static [&'static str],
    /// the certificate name (CN) it signs with now, compared whole (case ignored), not through
    /// `normalize_signer`, which would let "CrystalMark Ltd" pass for "CrystalMark Inc."
    to: &'static str,
    /// subject fields every certificate with the new name must carry: an EV certificate's registration
    /// number and its jurisdiction, which the CA checks, so a company that only shares the name doesn't pass
    fields: &'static [(&'static str, &'static str)],
    /// where the maker says so
    source: &'static str,
}

const RENAMES: &[Rename] = &[
    // Noriyuki Miyazaki (hiyohiyo) signed CrystalDiskInfo / CrystalDiskMark with Certum open-source
    // certificates in his own name ("Open Source Developer, Noriyuki Miyazaki", Sapporo, valid to 2025-02);
    // since 2025-05 his company signs them with a GlobalSign EV certificate (CN=CrystalMark Inc., Sapporo,
    // registration number 430001093727). crystalmark.info's Digital Signature page lists certificates 1–11
    // as "Noriyuki Miyazaki" / "Open Source Developer, Noriyuki Miyazaki" and the 12th (GlobalSign GCC R45 EV
    // CodeSigning CA 2020, 2025-05-21 – 2028-05-21) as "CrystalMark Inc.", and the site's menu links the
    // company (read 2026-12-20). On the 9800X3D (2026-12-20) CrystalDiskMark 8.0.5 Shizuku → 9.0.3 was
    // refused for it, as on other PCs; CrystalDiskInfo 9.9.2 there was already signed by the company.
    Rename {
        ids: "CrystalDewWorld.",
        from: &["Open Source Developer, Noriyuki Miyazaki", "Noriyuki Miyazaki"],
        to: "CrystalMark Inc.",
        fields: &[("SERIALNUMBER", "430001093727"), ("OID.1.3.6.1.4.1.311.60.2.1.3", "JP")],
        source: "https://crystalmark.info/en/information/digital-signature/",
    },
];

/// After `compare` said `Changed`: when the new installer's valid signature is a change in `RENAMES` from a
/// name in `expected`, that old name (as `expected` has it) and where the maker published the change.
pub fn known_rename(id: &str, expected: &[String], sig: &verify::SigInfo) -> Option<(String, &'static str)> {
    if sig.state != SigState::Valid {
        return None;
    }
    let parts = verify::subject_parts(&sig.subject);
    let has = |key: &str, value: &str| parts.iter().any(|(k, v)| k.eq_ignore_ascii_case(key) && v.trim() == value);
    let id = id.to_lowercase();
    RENAMES.iter().find_map(|r| {
        if !id.starts_with(&r.ids.to_lowercase()) || !sig.signer.trim().eq_ignore_ascii_case(r.to) || !r.fields.iter().all(|(k, v)| has(k, v)) {
            return None;
        }
        let old = expected.iter().find(|e| r.from.iter().any(|f| same_publisher(e, f)))?;
        Some((old.clone(), r.source))
    })
}

/// The exe in a DisplayIcon / UninstallString value, unless it is a Windows tool (msiexec, rundll32).
fn exe_path(v: &str) -> Option<PathBuf> {
    let v = v.trim();
    let s = if let Some(rest) = v.strip_prefix('"') {
        rest.split('"').next()?.to_string()
    } else {
        let i = v.to_ascii_lowercase().find(".exe")?;
        v[..i + 4].to_string()
    };
    let p = PathBuf::from(s.trim());
    let name = p.file_name()?.to_string_lossy().to_ascii_lowercase();
    if !name.ends_with(".exe") || name == "msiexec.exe" || name == "rundll32.exe" || !p.is_absolute() {
        return None;
    }
    Some(p)
}

fn arp_values(a: &InstalledApp) -> (String, String) {
    let hive = if a.scope == "user" { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE };
    let base = if a.x86 {
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"
    } else {
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"
    };
    let Ok(k) = RegKey::predef(hive).open_subkey_with_flags(format!(r"{base}\{}", a.key_name), KEY_READ) else {
        return Default::default();
    };
    let g = |n: &str| k.get_value::<String, _>(n).unwrap_or_default();
    (g("DisplayIcon"), g("UninstallString"))
}

/// The .exe files an MSI product installed: the key files of its components, from its cached package
/// (`LocalPackage` under C:\Windows\Installer, opened read-only) and MsiGetComponentPath. Many MSIs
/// record neither an install folder nor an exe icon: GitHub CLI's entry has only
/// "MsiExec.exe /X{…}", so the same-publisher check had no installed file to compare with (checked
/// 2026-12-16 on the 9700X workstation: gh.exe, signed by GitHub, Inc., is found this way). At most 6.
pub(crate) fn msi_exes(product: &str) -> Vec<PathBuf> {
    use windows::core::HSTRING;
    use windows::Win32::System::ApplicationInstallationAndServicing::{MsiGetComponentPathW, INSTALLSTATE_LOCAL};
    let prod = HSTRING::from(product);
    let mut out = vec![];
    let q = "SELECT `Component`.`ComponentId`, `File`.`FileName` FROM `Component`, `File` WHERE `Component`.`KeyPath` = `File`.`File`";
    msi_query(product, q, 2, &mut |row| {
        // FileName is "SHORT~1.EXE|Long name.exe" or just one of them
        let long = row[1].rsplit('|').next().unwrap_or_default().to_ascii_lowercase();
        if !row[0].is_empty() && long.ends_with(".exe") {
            let c = HSTRING::from(row[0].as_str());
            if let Some(path) = msi_text(&mut |p, n| unsafe { MsiGetComponentPathW(&prod, &c, Some(p), Some(n)) } == INSTALLSTATE_LOCAL) {
                out.push(PathBuf::from(path));
            }
        }
        out.len() < 6
    });
    out
}

/// One string out of an MSI call that fills a buffer and sets its length in characters.
fn msi_text(f: &mut dyn FnMut(windows::core::PWSTR, &mut u32) -> bool) -> Option<String> {
    let mut b = vec![0u16; 1024];
    let mut n = b.len() as u32;
    f(windows::core::PWSTR(b.as_mut_ptr()), &mut n).then(|| String::from_utf16_lossy(&b[..(n as usize).min(b.len())]))
}

/// Read rows of `cols` text columns from an installed MSI product's cached package (opened
/// read-only) until `each` returns false. Nothing happens when the product, its package or a table
/// the query names isn't there.
pub(crate) fn msi_query(product: &str, sql: &str, cols: u32, each: &mut dyn FnMut(&[String]) -> bool) {
    use windows::core::HSTRING;
    use windows::Win32::System::ApplicationInstallationAndServicing::*;
    if !(product.len() == 38 && product.starts_with('{') && product.ends_with('}')) {
        return;
    }
    let prod = HSTRING::from(product);
    unsafe {
        let Some(pkg) = msi_text(&mut |p, n| MsiGetProductInfoW(&prod, INSTALLPROPERTY_LOCALPACKAGE, Some(p), Some(n)) == 0) else { return };
        let mut db = MSIHANDLE::default();
        if MsiOpenDatabaseW(&HSTRING::from(pkg.as_str()), MSIDBOPEN_READONLY, &mut db) != 0 {
            return;
        }
        let mut view = MSIHANDLE::default();
        if MsiDatabaseOpenViewW(db, &HSTRING::from(sql), &mut view) == 0 {
            if MsiViewExecute(view, MSIHANDLE::default()) == 0 {
                let mut rec = MSIHANDLE::default();
                while MsiViewFetch(view, &mut rec) == 0 {
                    let row: Vec<String> = (1..=cols).map(|i| msi_text(&mut |p, n| MsiRecordGetStringW(rec, i, Some(p), Some(n)) == 0).unwrap_or_default()).collect();
                    MsiCloseHandle(rec);
                    if !each(&row) {
                        break;
                    }
                }
            }
            MsiCloseHandle(view);
        }
        MsiCloseHandle(db);
    }
}

/// Publishers that signed the installed program's own files: its icon exe, the .exe files at the
/// top of its install folder and its uninstaller (nothing under the Windows folder).
fn installed_signers(a: &InstalledApp) -> Vec<String> {
    let (icon, uninst) = arp_values(a);
    let mut files: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if !files.contains(&p) {
            files.push(p);
        }
    };
    if let Some(p) = exe_path(&icon) {
        add(p);
    }
    if !a.location.is_empty() {
        if let Ok(rd) = fs::read_dir(&a.location) {
            let mut exes: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")))
                .collect();
            exes.sort();
            for p in exes.into_iter().take(6) {
                add(p);
            }
        }
    }
    if let Some(p) = exe_path(&uninst) {
        add(p);
    }
    let win = util::env("SystemRoot").to_lowercase();
    let own = |p: &PathBuf| p.is_file() && (win.is_empty() || !p.to_string_lossy().to_lowercase().starts_with(&win));
    files.retain(|p| own(p));
    if files.is_empty() {
        // an MSI that records no install folder and only its cached icon under C:\Windows\Installer
        files = msi_exes(&a.key_name).into_iter().filter(|p| own(p)).collect();
    }
    files.truncate(8);
    for code in bundle_msis(&a.key_name, &a.version) {
        for p in msi_exes(&code) {
            if own(&p) && !files.contains(&p) {
                files.push(p);
            }
        }
    }
    signers_of(&files)
}

/// The MSI products that a setup bundle (WiX Burn) installed as the program itself. The bundle's
/// uninstall entry names only its own cached setup exe, which can carry another certificate than the
/// program: Windows Update's PowerShell 7.6.11 (7700X, 2026-12-21) is a bundle signed "Microsoft 3rd
/// Party Application Component" around an MSI whose pwsh.exe is signed "Microsoft Corporation", as is
/// the 7.7.1 package, which was refused. Windows Installer's dependency records say which products
/// belong to a bundle. Only a product with the bundle's own version that nothing else depends on
/// counts, so a runtime the bundle brought along (Visual C++) doesn't add its publisher.
fn bundle_msis(bundle: &str, version: &str) -> Vec<String> {
    if !crate::apps::is_guid_key(bundle) || version.is_empty() {
        return vec![];
    }
    let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"SOFTWARE\Classes\Installer\Dependencies", KEY_READ) else {
        return vec![];
    };
    let records = util::sub_keys(&root).into_iter().filter_map(|n| {
        let k = root.open_subkey_with_flags(&n, KEY_READ).ok()?;
        let dependents = util::sub_keys(&k.open_subkey_with_flags("Dependents", KEY_READ).ok()?);
        Some((k.get_value::<String, _>("").unwrap_or_default(), k.get_value::<String, _>("Version").unwrap_or_default(), dependents))
    });
    own_products(bundle, version, records)
}

/// `bundle_msis` without the registry: records are (product code, version, dependents).
fn own_products(bundle: &str, version: &str, records: impl Iterator<Item = (String, String, Vec<String>)>) -> Vec<String> {
    records
        .filter(|(code, v, deps)| crate::apps::is_guid_key(code) && !code.eq_ignore_ascii_case(bundle) && v == version && deps.len() == 1 && deps[0].eq_ignore_ascii_case(bundle))
        .map(|r| r.0)
        .take(4)
        .collect()
}

/// The distinct publishers whose valid signatures are on `files`.
fn signers_of(files: &[PathBuf]) -> Vec<String> {
    if files.is_empty() {
        return vec![];
    }
    let mut out: Vec<String> = Vec::new();
    for s in verify::authenticode_many(files) {
        if s.state == SigState::Valid && !s.signer.is_empty() && !out.iter().any(|x| same_publisher(x, &s.signer)) {
            out.push(s.signer);
        }
    }
    out
}

/// Publishers a new installer for `id` may be signed by.
pub fn expected_signers(id: &str, arp: Option<&InstalledApp>) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let t: Trust = load(&trust_file());
    if let Some(p) = t.publishers.get(&id.to_lowercase()) {
        if !p.signer.is_empty() {
            v.push(p.signer.clone());
        }
    }
    if let Some(a) = arp {
        let mut found = installed_signers(a);
        if found.is_empty() {
            // a Chromium browser's MSI entry (Edge's) names none of the browser's files: its own exe
            if let Some(exe) = crate::apps::browser_exe(id) {
                found = signers_of(&[exe]);
            }
        }
        for s in found {
            if !v.iter().any(|x| same_publisher(x, &s)) {
                v.push(s);
            }
        }
    }
    v
}

/// After a successful install: the next installer for `id` must come from the same publisher.
pub fn remember_publisher(id: &str, signer: &str, version: &str) {
    let _g = LOCK.lock();
    let f = trust_file();
    let mut t: Trust = load(&f);
    let id = id.to_lowercase();
    let date = chrono::Local::now().format("%Y-%m-%d").to_string();
    t.publishers.insert(id.clone(), Publisher { signer: signer.into(), version: version.into(), date });
    let prefix = format!("{id}|");
    t.allow_signer.retain(|k| !k.starts_with(&prefix));
    t.allow_new.retain(|k| !k.starts_with(&prefix));
    t.allow_unscanned.retain(|k| !k.starts_with(&prefix));
    t.allow_unsigned.retain(|k| !k.starts_with(&prefix));
    save(&f, &t);
}

pub fn signer_approved(id: &str, sha256: &str) -> bool {
    load::<Trust>(&trust_file()).allow_signer.contains(&key(id, sha256))
}

pub fn new_version_approved(id: &str, version: &str) -> bool {
    load::<Trust>(&trust_file()).allow_new.contains(&key(id, version))
}

/// The user's decision from the result list: "signer" approves one installer by SHA-256,
/// "wait" lets one version install before the waiting time is over.
pub fn approve(kind: &str, id: &str, value: &str) -> Result<(), String> {
    if id.is_empty() || value.is_empty() {
        return Err(tr!("缺少软件或版本"));
    }
    let _g = LOCK.lock();
    let f = trust_file();
    let mut t: Trust = load(&f);
    approve_in(&mut t, kind, id, value)?;
    save(&f, &t);
    Ok(())
}

fn approve_in(t: &mut Trust, kind: &str, id: &str, value: &str) -> Result<(), String> {
    let list = match kind {
        "signer" if value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit()) => &mut t.allow_signer,
        "wait" => &mut t.allow_new,
        "unscanned" if value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit()) => &mut t.allow_unscanned,
        "unsigned" if value == ANY_VERSION => &mut t.allow_unsigned,
        _ => return Err(tr!("不认识的确认类型")),
    };
    let k = key(id, value);
    if !list.contains(&k) {
        list.push(k);
    }
    if list.len() > 200 {
        list.drain(..list.len() - 200);
    }
    Ok(())
}

// ------------------------------------------------------------------ waiting time

/// Folder of a version in microsoft/winget-pkgs: "Mozilla.Firefox" 133.0 → manifests/m/Mozilla/Firefox/133.0
pub fn catalog_path(id: &str, version: &str) -> Option<String> {
    let first = id.chars().next()?.to_ascii_lowercase();
    if !first.is_ascii_alphanumeric() || version.is_empty() || version.eq_ignore_ascii_case("unknown") || id.contains('/') {
        return None;
    }
    Some(format!("manifests/{}/{}/{}", first, id.replace('.', "/"), version))
}

fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s).ok().map(|t| t.with_timezone(&Utc))
}

/// When `version` of `id` last changed in Microsoft's winget catalogue (the newest commit in its
/// folder of microsoft/winget-pkgs, usually the one that added it). Cached once read, so a change
/// to the manifest after the first lookup isn't seen.
fn catalog_date(id: &str, version: &str) -> Option<DateTime<Utc>> {
    let k = key(id, version);
    if let Some(t) = load::<Dates>(&dates_file()).catalog.get(&k).and_then(|s| parse_time(s)) {
        return Some(t);
    }
    let path = catalog_path(id, version)?;
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("RigWise/", env!("CARGO_PKG_VERSION"), " (Windows)"))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .ok()?;
    let url = reqwest::Url::parse_with_params(
        "https://api.github.com/repos/microsoft/winget-pkgs/commits",
        &[("path", path.as_str()), ("per_page", "100")],
    )
    .ok()?;
    // A lost connection is tried again: a single one made HWiNFO 8.70 count as out for 0 hours when it
    // had been for 26 (a 9800X3D PC, 2026-12-23). Where GitHub gave no answer a few minutes ago, one try
    // is enough, or every update of a batch would wait for it.
    static SILENT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let silent = |set: Option<Option<std::time::Instant>>| {
        let mut g = SILENT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = set {
            *g = v;
        }
        g.is_some_and(|t| t.elapsed() < Duration::from_secs(600))
    };
    let mut answer = None;
    for n in 0..if silent(None) { 1 } else { 3 } {
        std::thread::sleep(Duration::from_secs(2 * n));
        match client.get(url.clone()).header("Accept", "application/vnd.github+json").send() {
            Ok(r) => {
                answer = Some(r);
                break;
            }
            Err(e) => util::log(&format!("winget-pkgs date for {id} {version}: {}", crate::drivers::web_error(e))),
        }
    }
    silent(Some(answer.is_none().then(std::time::Instant::now)));
    let r = answer?;
    if !r.status().is_success() {
        util::log(&format!("winget-pkgs date for {id} {version}: HTTP {}", r.status()));
        return None;
    }
    let v: serde_json::Value = r.json().ok()?;
    // the newest commit that touched this version's manifests (GitHub lists newest first): a later
    // commit that changed the installer's hash (an unversioned vendor URL, Logitech) starts the wait
    // again for the new file
    let s = v.as_array()?.first()?["commit"]["committer"]["date"].as_str()?.to_string();
    let t = parse_time(&s)?;
    let _g = LOCK.lock();
    let f = dates_file();
    let mut d: Dates = load(&f);
    d.catalog.insert(k, s);
    save(&f, &d);
    Some(t)
}

// ------------------------------------------------------------------ a maker's replaced file

/// Why winget refused a download whose SHA-256 didn't match the manifest (0x8A150011), as far
/// as can be told without the file: winget deletes it ("Installer hash does not match; this cannot
/// be overridden when running as admin"). Found 2026-12-17: ASUS put DisplayWidget Center 1.5.4 at
/// the same address as 1.5.3 (…/DisplayWidgetCenter.zip, Last-Modified 2026-12-11), winget-pkgs
/// still had 1.5.3's hash from 2026-11-13, and the new file was signed by ASUSTeK like the
/// installed copy: nothing was wrong but the record. Logitech's addresses work the same way.
#[derive(Debug, PartialEq)]
pub enum HashMismatch {
    /// the address names no version, and the maker's server says the file changed then, after
    /// the version entered winget-pkgs
    Replaced(DateTime<Utc>),
    /// the address names no version
    Unversioned,
    /// the maker's server answers programs with a web page instead of the file (bot protection):
    /// Micron's assets.micron.com gave winget a 269-byte "Request Rejected" page for Crucial
    /// Storage Executive (2026-12-17), so that package can't be installed through winget at all
    Rejected,
    /// the address names the version, or the manifest couldn't be read
    Unknown,
}

pub fn hash_mismatch(id: &str, version: &str) -> HashMismatch {
    let Some(path) = catalog_path(id, version) else { return HashMismatch::Unknown };
    let Ok(client) = reqwest::blocking::Client::builder()
        .user_agent(concat!("RigWise/", env!("CARGO_PKG_VERSION"), " (Windows)"))
        .redirect(crate::drivers::https_redirects())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
    else {
        return HashMismatch::Unknown;
    };
    // the installer manifest, or a singleton manifest in older folders
    let mut urls = vec![];
    for name in [format!("{id}.installer.yaml"), format!("{id}.yaml")] {
        let u = format!("https://raw.githubusercontent.com/microsoft/winget-pkgs/master/{path}/{name}");
        if let Ok(r) = client.get(&u).send() {
            if r.status().is_success() {
                urls = installer_urls(&r.text().unwrap_or_default());
                break;
            }
        }
    }
    if urls.is_empty() {
        return HashMismatch::Unknown;
    }
    let seen: Vec<(bool, Option<DateTime<Utc>>)> = urls.iter().filter(|u| u.starts_with("https://")).filter_map(|u| probe(&client, u)).collect();
    if seen.iter().any(|(page, _)| *page) {
        return HashMismatch::Rejected;
    }
    if urls.iter().any(|u| names_version(u, version)) {
        return HashMismatch::Unknown;
    }
    let changed = seen.iter().find_map(|(_, t)| *t);
    match (changed, catalog_date(id, version)) {
        (Some(t), Some(added)) if t > added + chrono::Duration::days(1) => HashMismatch::Replaced(t),
        _ => HashMismatch::Unversioned,
    }
}

/// Every InstallerUrl of a winget manifest (the manifest-wide one and each installer's).
fn installer_urls(yaml: &str) -> Vec<String> {
    let Ok(v) = serde_yaml::from_str::<serde_yaml::Value>(yaml) else { return vec![] };
    let mut out: Vec<String> = vec![];
    let mut add = |x: &serde_yaml::Value| {
        if let Some(u) = x.get("InstallerUrl").and_then(|u| u.as_str()) {
            if !out.iter().any(|o| o == u) {
                out.push(u.to_string());
            }
        }
    };
    add(&v);
    if let Some(list) = v.get("Installers").and_then(|l| l.as_sequence()) {
        list.iter().for_each(&mut add);
    }
    out
}

/// Whether a download address carries the version: "Git-2.56.1.2-64-bit.exe", "v1_5_3", "153".
pub(crate) fn names_version(url: &str, version: &str) -> bool {
    let u = url.to_ascii_lowercase();
    let v = version.trim().to_ascii_lowercase();
    let mut forms = vec![v.clone(), v.replace('.', "_"), v.replace('.', "-")];
    let mut short = v.as_str();
    while short.matches('.').count() > 1 && short.ends_with(".0") {
        short = &short[..short.len() - 2];
        forms.push(short.to_string());
    }
    let compact = v.replace('.', "");
    if compact.len() >= 3 {
        forms.push(compact);
    }
    forms.iter().filter(|f| f.len() >= 2).any(|f| u.contains(f.as_str()))
}

/// When the server says the file last changed (HEAD, else the first byte of a GET).
/// What an installer address serves a program now, from the headers of a one-byte request (what a
/// download sees first): whether it is a web page (text/…, which no installer is served as) and
/// its Last-Modified time. None when the request fails.
fn probe(client: &reqwest::blocking::Client, url: &str) -> Option<(bool, Option<DateTime<Utc>>)> {
    let r = client.get(url).header("Range", "bytes=0-0").send().ok().filter(|r| r.status().is_success())?;
    let header = |name: &str| r.headers().get(name).and_then(|v| v.to_str().ok()).map(|v| v.trim().to_ascii_lowercase());
    let page = header("content-type").is_some_and(|t| t.starts_with("text/"));
    let changed = r.headers().get("last-modified").and_then(|v| v.to_str().ok()).and_then(|v| DateTime::parse_from_rfc2822(v).ok()).map(|t| t.with_timezone(&Utc));
    Some((page, changed))
}

/// Remember when each offered version was first seen (the fallback for the waiting time).
pub fn note_offered(updates: &[AppUpdate]) {
    let _g = LOCK.lock();
    let f = dates_file();
    let mut d: Dates = load(&f);
    let now = Utc::now().to_rfc3339();
    let mut changed = false;
    for u in updates {
        if u.available.is_empty() || u.available.eq_ignore_ascii_case("unknown") {
            continue;
        }
        let k = key(&u.id, &u.available);
        if !d.first_seen.contains_key(&k) {
            d.first_seen.insert(k, now.clone());
            changed = true;
        }
    }
    if changed {
        save(&f, &d);
    }
}

fn first_seen(id: &str, version: &str) -> DateTime<Utc> {
    let _g = LOCK.lock();
    let f = dates_file();
    let mut d: Dates = load(&f);
    let k = key(id, version);
    if let Some(t) = d.first_seen.get(&k).and_then(|s| parse_time(s)) {
        return t;
    }
    let now = Utc::now();
    d.first_seen.insert(k, now.to_rfc3339());
    save(&f, &d);
    now
}

/// How long `version` of `id` has been out, in hours, and whether that came from the winget
/// catalogue (true) or from the first scan on this PC that offered it (false).
pub fn release_age_hours(id: &str, version: &str) -> (i64, bool) {
    match catalog_date(id, version) {
        Some(t) => ((Utc::now() - t).num_hours().max(0), true),
        None => ((Utc::now() - first_seen(id, version)).num_hours().max(0), false),
    }
}

/// An offered version that is still in its waiting time: hours left until it may be installed.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Waiting {
    pub id: String,
    pub version: String,
    pub hours: i64,
}

/// Which of the offered versions still have to wait, for the software list: it used to say so only
/// after 更新 had been clicked (three PCs asked for it, 2026-12-24). Only versions whose date the
/// winget catalogue gave: "first seen here just now" would call a version out for weeks new. Nothing
/// is refused by this list, `prepare` in apps.rs asks again.
pub fn waiting(updates: &[AppUpdate], min_days: u32) -> Vec<Waiting> {
    if min_days == 0 {
        return vec![];
    }
    updates
        .iter()
        .filter(|u| !u.ignored && u.source.eq_ignore_ascii_case("winget"))
        .filter(|u| !new_version_approved(&u.id, &u.available))
        // GitHub answers 60 questions an hour, and each version is asked about once
        .take(40)
        .filter_map(|u| {
            let age = (Utc::now() - catalog_date(&u.id, &u.available)?).num_hours().max(0);
            let hours = hours_left(age, min_days)?;
            Some(Waiting { id: u.id.clone(), version: u.available.clone(), hours })
        })
        .collect()
}

/// Hours still to wait, or None when the version is old enough.
pub fn hours_left(age_hours: i64, min_days: u32) -> Option<i64> {
    let need = min_days as i64 * 24;
    (min_days > 0 && age_hours < need).then(|| need - age_hours)
}

/// Days still to wait, rounded to the nearest day and at least 1 (the messages say "about"), or
/// None when the version is old enough: 25
/// hours left read "about 2 days" when this rounded up (VS Code at 47 of 72 hours, BD790i, 2026-12-18).
pub fn days_left(age_hours: i64, min_days: u32) -> Option<i64> {
    let need = min_days as i64 * 24;
    if min_days == 0 || age_hours >= need {
        None
    } else {
        Some(((need - age_hours + 12) / 24).max(1))
    }
}

// ------------------------------------------------------------------ stopped before the installer ran

/// Why an install stopped before its installer ran.
#[derive(Debug, Clone)]
pub enum Stop {
    /// refused, or something failed
    No(String),
    /// waits for the user's decision: what to say, and what the window's button approves
    Ask(String, ItemAction),
}

impl From<String> for Stop {
    fn from(e: String) -> Self {
        Stop::No(e)
    }
}

impl Stop {
    /// Into the item's result and its line in the window.
    pub fn put(self, r: &mut ItemResult, item: &str, rep: &Reporter) {
        let (msg, stage) = match self {
            Stop::No(m) => (m, "error"),
            Stop::Ask(m, a) => {
                r.checks.push(scan_setting_hint());
                r.action = Some(a);
                (m, "hold")
            }
        };
        rep.send(item, stage, &msg);
        r.message = msg;
    }
}

/// The install of the last job that waits for the user's decision, for the commands that answer with
/// text only (Intel's tool, a maker's app, 另装, the Armoury Crate repair): the window asks for it
/// after such a command failed (`held_install`). Installs run one at a time, so one is enough.
static HELD: Mutex<Option<Held>> = Mutex::new(None);

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Held {
    pub kind: String,
    pub id: String,
    pub value: String,
}

/// The text of a stop, keeping what it waits for in `HELD`.
pub fn hold(id: &str, s: Stop) -> String {
    match s {
        Stop::No(m) => m,
        Stop::Ask(m, a) => {
            *HELD.lock().unwrap_or_else(|e| e.into_inner()) = Some(Held { kind: a.kind, id: id.into(), value: a.value });
            m
        }
    }
}

pub fn take_held() -> Option<Held> {
    HELD.lock().unwrap_or_else(|e| e.into_inner()).take()
}

// ------------------------------------------------------------------ the virus scan before an install

/// What the scan of one file means.
#[derive(Debug, Clone, PartialEq)]
pub enum Scan {
    /// a line for the result's checks: nothing found, or another antivirus guards this PC
    Fine(String),
    Threat(String),
    /// nothing has looked at the file; the reason as a sentence without its full stop
    NotScanned(String),
}

/// Scan `file` with Microsoft Defender. Where Defender can't, another antivirus that Windows lists as
/// on will do: it has switched Defender off and checks every file itself as it opens.
pub fn scan(file: &Path) -> Scan {
    judge(verify::defender_scan(file), crate::defender::other_guard)
}

fn judge(s: ScanInfo, other: impl FnOnce() -> Result<Option<String>, String>) -> Scan {
    match s.state {
        ScanState::Clean => Scan::Fine(format!("✔ {}", s.detail)),
        ScanState::Threat => Scan::Threat(s.detail),
        ScanState::Unavailable => match other() {
            Ok(Some(name)) => Scan::Fine(tr!("ℹ 没有用 Defender 扫描：这台电脑由 {name} 保护，它会在文件打开时自己检查", name)),
            Ok(None) => Scan::NotScanned(tr!("{detail}，Windows 里也没有开着的其他杀毒软件", detail = s.detail)),
            Err(_) => Scan::NotScanned(tr!("{detail}，也没能确认有没有别的杀毒软件在保护这台电脑", detail = s.detail)),
        },
    }
}

fn scan_setting_hint() -> String {
    tr!("ℹ 这台电脑本来就不用 Defender 的话，可以在“设置”里关掉“安装前用 Microsoft Defender 扫描安装包”，以后不再为这个停下来")
}

/// `scan` for an installer that is about to run: Ok = the line for the checks. An installer nothing has
/// looked at stops until the user approves it; `value` is what that approval is for, "" = the file's own
/// SHA-256 (an update in several files gives one value for all of them, `files_value`).
pub fn scanned(file: &Path, id: &str, value: &str) -> Result<String, Stop> {
    let why = match scan(file) {
        Scan::Fine(line) => return Ok(line),
        Scan::Threat(d) => return Err(Stop::No(tr!("{detail}，已拒绝安装", detail = d))),
        Scan::NotScanned(d) => d,
    };
    let value = if value.is_empty() { verify::sha256_file(file)? } else { value.to_string() };
    if unscanned_approved(id, &value) {
        return Ok(tr!("⚠ {why}。你已确认不扫描也安装", why));
    }
    util::log(&format!("{id}: not scanned, held ({why})"));
    Err(Stop::Ask(
        tr!("还没有安装：{why}，所以没查过这个安装包有没有病毒。可以过一会儿再试；想现在就装，点“仍然安装”", why),
        ItemAction { kind: "unscanned".into(), value, same_kind: String::new() },
    ))
}

/// One value for an update in several files, from the checksums their names carry.
pub fn files_value(checksums: &[String]) -> String {
    use sha2::{Digest, Sha256};
    let mut l: Vec<String> = checksums.iter().map(|c| c.to_lowercase()).collect();
    l.sort();
    hex::encode(Sha256::digest(l.join("|").as_bytes()))
}

fn unscanned_approved(id: &str, sha256: &str) -> bool {
    load::<Trust>(&trust_file()).allow_unscanned.contains(&key(id, sha256))
}

/// A file that a run before left when it stopped to ask, and that the user has approved since: it
/// needs no second download (graphics drivers are close to 1 GB). Every other check runs again.
pub fn kept(file: &Path, id: &str) -> bool {
    file.is_file() && load::<Trust>(&trust_file()).allow_unscanned.iter().any(|k| k.starts_with(&key(id, ""))) && verify::sha256_file(file).is_ok_and(|h| unscanned_approved(id, &h))
}

/// Whether the user trusts this program although no signature names its maker.
pub fn unsigned_approved(id: &str) -> bool {
    load::<Trust>(&trust_file()).allow_unsigned.contains(&key(id, ANY_VERSION))
}

#[cfg(test)]
mod tests {
    #[test]
    fn replaced_file_addresses() {
        let yaml = "PackageIdentifier: Asus.DisplayWidgetCenter\nPackageVersion: 1.5.3\nInstallerType: zip\nInstallers:\n- Architecture: x64\n  InstallerUrl: https://dlcdnets.asus.com/pub/ASUS/LCD%20Monitors/App/DisplayWidgetCenter/DisplayWidgetCenter.zip\n  InstallerSha256: CB2C86C5C23712387797B9FEF9730C18F1DC7F3BCAA4551B912B4CB6A7C4D98D\nManifestType: installer\nManifestVersion: 1.10.0\n";
        let urls = installer_urls(yaml);
        assert_eq!(urls, vec!["https://dlcdnets.asus.com/pub/ASUS/LCD%20Monitors/App/DisplayWidgetCenter/DisplayWidgetCenter.zip".to_string()]);
        assert!(!names_version(&urls[0], "1.5.3"));
        assert!(names_version("https://github.com/git-for-windows/git/releases/download/v2.56.1.windows.2/Git-2.56.1.2-64-bit.exe", "2.56.1.2"));
        assert!(names_version("https://example.com/app_1_5_3_setup.exe", "1.5.3"));
        assert!(names_version("https://example.com/app-24.1-x64.msi", "24.1.0.0"));
        assert!(names_version("https://example.com/setup153.exe", "1.5.3"));
        assert!(!names_version("https://download01.logi.com/web/ftp/pub/techsupport/gaming/lghub_installer.exe", "2026.11.123456"));
        // manifest-wide address plus a per-installer one
        let yaml2 = "InstallerUrl: https://a.example/x.exe\nInstallers:\n- Architecture: x86\n- Architecture: x64\n  InstallerUrl: https://a.example/y.exe\n";
        assert_eq!(installer_urls(yaml2).len(), 2);
        assert!(installer_urls("not: [yaml").is_empty());
    }
    #[test]
    #[ignore]
    fn live_hash_mismatch() {
        // RIGWISE_HM="Asus.DisplayWidgetCenter=1.5.3"
        let arg = std::env::var("RIGWISE_HM").unwrap_or_else(|_| "Asus.DisplayWidgetCenter=1.5.3".into());
        let (id, v) = arg.split_once('=').unwrap();
        println!("{id} {v}: {:?}", hash_mismatch(id, v));
    }
    use super::*;

    /// Defender couldn't scan the file: another antivirus that is on will do, otherwise the user decides.
    #[test]
    fn a_failed_scan_is_no_clean_one() {
        let info = |state| ScanInfo { state, detail: "d".into() };
        let none = || Ok(None);
        assert!(matches!(judge(info(ScanState::Clean), none), Scan::Fine(l) if l.starts_with('✔')));
        assert_eq!(judge(info(ScanState::Threat), || Ok(Some("Norton 360".into()))), Scan::Threat("d".into()));
        assert!(matches!(judge(info(ScanState::Unavailable), || Ok(Some("Norton 360".into()))), Scan::Fine(l) if l.starts_with('ℹ') && l.contains("Norton 360")));
        assert!(matches!(judge(info(ScanState::Unavailable), none), Scan::NotScanned(w) if w.starts_with('d')));
        // Windows gave no answer: not a claim that nothing else guards the PC
        let (a, b) = (judge(info(ScanState::Unavailable), none), judge(info(ScanState::Unavailable), || Err("0x80070422".into())));
        assert!(matches!(&b, Scan::NotScanned(_)) && a != b);
    }

    #[test]
    fn what_an_approval_covers() {
        let mut t = Trust::default();
        let (one, two) = ("a".repeat(64), "b".repeat(64));
        approve_in(&mut t, "unscanned", "nvidia", &one).unwrap();
        assert!(t.allow_unscanned.contains(&key("NVIDIA", &one)) && !t.allow_unscanned.contains(&key("nvidia", &two)));
        assert!(approve_in(&mut t, "unscanned", "nvidia", "619.05").is_err(), "one file, not a version");
        approve_in(&mut t, "unsigned", "7zip.7zip", ANY_VERSION).unwrap();
        assert!(t.allow_unsigned.contains(&key("7zip.7zip", ANY_VERSION)));
        assert!(approve_in(&mut t, "unsigned", "7zip.7zip", "26.01").is_err());
        assert!(approve_in(&mut t, "anything", "x", "y").is_err());
        // a file written before these two lists existed still loads
        let old: Trust = serde_json::from_str(r#"{"publishers":{},"allow_signer":["x|y"],"allow_new":[]}"#).unwrap();
        assert!(old.allow_signer.len() == 1 && old.allow_unscanned.is_empty() && old.allow_unsigned.is_empty());
    }

    #[test]
    fn several_files_one_approval() {
        let v = |l: &[&str]| files_value(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(v(&["AA", "bb"]), v(&["bb", "aa"]));
        assert_ne!(v(&["aa", "bb"]), v(&["aa"]));
        assert_eq!(v(&["aa"]).len(), 64);
    }

    #[test]
    fn a_stop_reaches_the_window() {
        let ask = || Stop::Ask("m".into(), ItemAction { kind: "unscanned".into(), value: "v".into(), same_kind: String::new() });
        let mut r = ItemResult::default();
        ask().put(&mut r, "x", &Reporter::silent("apps"));
        assert!(!r.ok && r.message == "m" && r.action.is_some_and(|a| a.value == "v"));
        assert_eq!(hold("x", ask()), "m");
        assert_eq!(take_held(), Some(Held { kind: "unscanned".into(), id: "x".into(), value: "v".into() }));
        assert_eq!(hold("x", Stop::No("n".into())), "n");
        assert_eq!(take_held(), None);
    }

    #[test]
    fn publisher_names() {
        assert!(same_publisher("CPUID S.A.R.L.", "CPUID"));
        assert!(same_publisher("Google LLC", "Google Inc."));
        assert!(same_publisher("Microsoft Corporation", "microsoft corp"));
        assert!(same_publisher("腾讯科技(深圳)有限公司", "腾讯科技（深圳）有限公司")); // i18n-ignore
        assert!(!same_publisher("Mozilla Corporation", "Mozilla Foundation"));
        assert!(!same_publisher("CPUID", "CPU-ID Software Ltd"));
        assert!(!same_publisher("", ""));
        assert_eq!(normalize_signer("Inc"), "inc"); // never strip the whole name
    }

    #[test]
    fn signer_decisions() {
        let exp = vec!["CPUID".to_string()];
        assert_eq!(compare(&[], &SigState::NotSigned, ""), SignerCheck::NoReference);
        assert_eq!(compare(&exp, &SigState::Valid, "CPUID S.A.R.L."), SignerCheck::Same("CPUID".into()));
        assert_eq!(
            compare(&exp, &SigState::Valid, "Evil Ltd"),
            SignerCheck::Changed { expected: exp.clone(), actual: "Evil Ltd".into() }
        );
        // signed before, unsigned now: refused
        assert_eq!(compare(&exp, &SigState::NotSigned, ""), SignerCheck::Changed { expected: exp.clone(), actual: String::new() });
        // a valid-looking name with an untrusted chain doesn't count
        assert_eq!(compare(&exp, &SigState::Unknown, "CPUID"), SignerCheck::Changed { expected: exp, actual: String::new() });
    }

    #[test]
    fn maker_published_renames() {
        // the subject of CrystalDiskMark 9.0.3's certificate, as Get-AuthenticodeSignature gives it
        const EV: &str = r#"CN=CrystalMark Inc., O=CrystalMark Inc., STREET="5-31-1, Minami 2-Jo Nishi", L="Sapporo, Chuo-ku", S=Hokkaido, C=JP, OID.1.3.6.1.4.1.311.60.2.1.3=JP, SERIALNUMBER=430001093727, OID.2.5.4.15=Private Organization"#;
        let sig = |state: SigState, subject: &str| verify::SigInfo { state, signer: verify_cn(subject), detail: String::new(), subject: subject.into() };
        fn verify_cn(s: &str) -> String {
            verify::subject_parts(s).into_iter().find(|(k, _)| k == "CN").map(|(_, v)| v).unwrap_or_default()
        }
        let old = vec!["Open Source Developer, Noriyuki Miyazaki".to_string()];
        let cdm = "CrystalDewWorld.CrystalDiskMark.ShizukuEdition";
        let src = "https://crystalmark.info/en/information/digital-signature/";
        assert_eq!(known_rename(cdm, &old, &sig(SigState::Valid, EV)), Some((old[0].clone(), src)));
        // the oldest certificates name him without "Open Source Developer"
        assert!(known_rename("crystaldewworld.crystaldiskinfo", &["Noriyuki Miyazaki".to_string()], &sig(SigState::Valid, EV)).is_some());
        // another package, another old publisher, a broken signature: no
        assert_eq!(known_rename("Other.Tool", &old, &sig(SigState::Valid, EV)), None);
        assert_eq!(known_rename(cdm, &["Evil Ltd".to_string()], &sig(SigState::Valid, EV)), None);
        assert_eq!(known_rename(cdm, &old, &sig(SigState::Bad, EV)), None);
        assert_eq!(known_rename(cdm, &old, &sig(SigState::Unknown, EV)), None);
        // a certificate with the name but without the company's registration number, or with another one
        assert_eq!(known_rename(cdm, &old, &sig(SigState::Valid, "CN=CrystalMark Inc., O=CrystalMark Inc., C=US")), None);
        assert_eq!(known_rename(cdm, &old, &sig(SigState::Valid, &EV.replace("430001093727", "430001093728"))), None);
        // the number hidden inside a quoted name is no field of its own
        let quoted = r#"CN="CrystalMark Inc.", O="X, SERIALNUMBER=430001093727, OID.1.3.6.1.4.1.311.60.2.1.3=JP", C=JP"#;
        assert_eq!(known_rename(cdm, &old, &sig(SigState::Valid, quoted)), None);
        // the new name is compared whole, not with the legal form dropped
        assert_eq!(known_rename(cdm, &old, &sig(SigState::Valid, &EV.replace("CN=CrystalMark Inc.", "CN=CrystalMark Ltd"))), None);
    }

    #[test]
    fn uninstall_values() {
        assert_eq!(exe_path(r#""C:\Program Files\CPUID\CPU-Z\cpuz.exe",0"#), Some(PathBuf::from(r"C:\Program Files\CPUID\CPU-Z\cpuz.exe")));
        assert_eq!(exe_path(r"C:\Program Files\App\unins000.exe /SILENT"), Some(PathBuf::from(r"C:\Program Files\App\unins000.exe")));
        assert_eq!(exe_path("MsiExec.exe /X{12345678-1234-1234-1234-123456789012}"), None);
        assert_eq!(exe_path(r"rundll32.exe C:\x.dll,Uninstall"), None);
        assert_eq!(exe_path("app.exe"), None);
        assert_eq!(exe_path(""), None);
        // only product codes are looked up; one that isn't installed gives nothing
        assert!(msi_exes("{bad}").is_empty());
        assert!(msi_exes("Git_is1").is_empty());
        assert!(msi_exes("{00000000-0000-0000-0000-000000000000}").is_empty());
    }

    #[test]
    fn catalog_paths_and_waiting() {
        assert_eq!(catalog_path("Mozilla.Firefox", "133.0").as_deref(), Some("manifests/m/Mozilla/Firefox/133.0"));
        assert_eq!(
            catalog_path("Microsoft.VisualStudio.2022.BuildTools", "17.12.3").as_deref(),
            Some("manifests/m/Microsoft/VisualStudio/2022/BuildTools/17.12.3")
        );
        assert_eq!(catalog_path("7zip.7zip", "24.09").as_deref(), Some("manifests/7/7zip/7zip/24.09"));
        assert_eq!(catalog_path("X.Y", "Unknown"), None);
        assert_eq!(days_left(10, 3), Some(3));
        assert_eq!(days_left(49, 3), Some(1));
        assert_eq!(days_left(47, 3), Some(1));
        assert_eq!(days_left(30, 3), Some(2));
        assert_eq!(days_left(71, 3), Some(1));
        assert_eq!(days_left(72, 3), None);
        assert_eq!(days_left(0, 0), None);
        // the software page's own wait ends at the same hour
        for (age, days) in [(0, 3), (47, 3), (71, 3), (72, 3), (500, 3), (0, 0), (23, 1)] {
            assert_eq!(hours_left(age, days).is_some(), days_left(age, days).is_some(), "{age} h of {days} days");
        }
        assert_eq!(hours_left(47, 3), Some(25));
        assert_eq!(waiting(&[], 3), vec![]);
    }

    /// Publishers of programs installed on this PC (read-only).
    #[test]
    #[ignore]
    fn live_installed_signers() {
        let apps = crate::apps::installed_apps();
        let mut shown = 0;
        for a in apps.iter().filter(|a| !a.location.is_empty()) {
            println!("{:<40} {:?}", a.name.chars().take(40).collect::<String>(), installed_signers(a));
            shown += 1;
            if shown == 12 {
                break;
            }
        }
        assert!(shown > 0);
        // MSI products without an install folder: their files come from the cached package
        for a in apps.iter().filter(|a| a.location.is_empty() && a.key_name.starts_with('{') && a.key_name.len() == 38).take(12) {
            println!("MSI {:<36} {:?} {:?}", a.name.chars().take(36).collect::<String>(), msi_exes(&a.key_name).first(), installed_signers(a));
        }
        // Edge's MSI entry holds no files: the browser's own exe stands in (9950X / X870E APEX)
        if let Some(edge) = apps.iter().find(|a| a.name.starts_with("Microsoft Edge") && !a.name.contains("WebView")) {
            let exe = crate::apps::browser_exe("Microsoft.Edge");
            // the exe alone, apart from a publisher remembered after an earlier install
            let from_exe = exe.as_ref().map(|p| signers_of(std::slice::from_ref(p))).unwrap_or_default();
            println!(
                "Microsoft.Edge ({}): entry files {:?}, exe {exe:?} {from_exe:?}, expected {:?}",
                edge.key_name,
                installed_signers(edge),
                expected_signers("Microsoft.Edge", Some(edge))
            );
            assert!(from_exe.iter().any(|s| s.contains("Microsoft")), "Edge's publisher not found");
        }
    }

    #[test]
    fn bundle_products_are_its_own_only() {
        let (bundle, other) = ("{23a3c2d3-267d-4717-875d-729eb5f18041}", "{89f38cab-6a94-4b76-9839-0af9118c1e8e}");
        let msi = "{4459916E-F97B-437A-B808-69E4B3AC70AA}";
        let rec = |code: &str, v: &str, deps: &[&str]| (code.to_string(), v.to_string(), deps.iter().map(|d| d.to_string()).collect::<Vec<_>>());
        let find = |r: Vec<(String, String, Vec<String>)>| own_products(bundle, "7.6.11.0", r.into_iter());
        // the bundle's record of itself, then the program it installed
        assert_eq!(find(vec![rec(bundle, "7.6.11.0", &[bundle]), rec(msi, "7.6.11.0", &["{23A3C2D3-267D-4717-875D-729EB5F18041}"])]), [msi]);
        // a runtime it brought along, a product another bundle needs too, somebody else's product
        assert!(find(vec![rec(msi, "14.52.37029", &[bundle])]).is_empty());
        assert!(find(vec![rec(msi, "7.6.11.0", &[bundle, other])]).is_empty());
        assert!(find(vec![rec(msi, "7.6.11.0", &[other])]).is_empty());
        assert!(find(vec![rec("", "7.6.11.0", &[bundle])]).is_empty());
    }

    /// Publishers found for the programs a setup bundle installed (read-only).
    #[test]
    #[ignore]
    fn live_bundle_signers() {
        for a in crate::apps::installed_apps() {
            let own = bundle_msis(&a.key_name, &a.version);
            if !own.is_empty() {
                println!("BUNDLE {} {} {own:?} {:?}", a.name, a.version, installed_signers(&a));
            }
        }
    }

    /// Reads a real date from microsoft/winget-pkgs (needs the internet).
    #[test]
    #[ignore]
    fn live_catalog_date() {
        let t = catalog_date("7zip.7zip", "24.09").expect("date");
        println!("7zip 24.09 last changed {t}");
        // the newest commit in the folder: 2024 when the version was added, 2026-08-13 since the
        // catalogue's maintainers touched its manifests again (seen 2026-12-24)
        assert!(t >= super::parse_time("2024-11-01T00:00:00Z").unwrap() && t <= chrono::Utc::now());
    }
}
