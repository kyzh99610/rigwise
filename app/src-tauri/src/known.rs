//! 已知问题核对: hardware and firmware with a defect that its maker (or Microsoft, CERT/CC) publicly
//! confirmed, checked against this PC. Read-only and offline: the list is built in, and every entry
//! names where the confirmation was published. Forum reports alone never make an entry, and an
//! entry says "affected" only when what Windows reports proves it (model, revision, firmware,
//! version, date); when it can't be told, it says so.
//!
//! To add an entry: write a `fn(&Facts) -> Known` below, add it to `CHECKS`, give it a new 8-hex id
//! (a hash of its Chinese title, like the tips) and a test with the values that make it fire.

use serde::Serialize;

/// One entry of the list, as it stands on this PC.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Known {
    /// stable 8-hex id, also the id of the tip made from an affected entry
    pub id: String,
    /// "bad": this PC has the problem; "fixed": it has the affected hardware, with the maker's fix
    /// (BIOS, microcode, driver or firmware) in place; "ok": it has the hardware, but a model,
    /// revision or set-up the problem doesn't touch; "unknown": it has the hardware but the version
    /// can't be read; "none": not on this PC
    pub state: String,
    pub area: String,
    /// the problem, the same text whatever this PC has
    pub title: String,
    /// the matching device(s) on this PC with the version that decided the state
    pub device: String,
    /// why this state (what happens, what fixes it)
    pub detail: String,
    /// what to do, for "bad" only
    pub how: Vec<String>,
    /// who confirmed it ("Intel", "Samsung (statement to Tom's Hardware)")
    pub source: String,
    pub url: String,
    /// another tip already covers this (the Raptor Lake microcode tips): no second one
    #[serde(skip)]
    pub own_tip: bool,
    /// an affected entry whose harm is limited (needs admin rights on this PC first): its tip is
    /// "info", not a warning
    #[serde(skip)]
    pub mild: bool,
}

/// What the checks look at, gathered once per hardware scan (`facts`), so tests can feed values.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub intel: bool,
    pub amd: bool,
    pub family: u32,
    pub model: u32,
    pub microcode: Option<u32>,
    pub mobile: bool,
    pub cpu_name: String,
    pub socket: String,
    /// SMBIOS BIOS date as (year, month, day)
    pub bios_date: Option<(u32, u32, u32)>,
    /// "American Megatrends Inc. 4505 (11/29/2025)"-style text for the device line
    pub bios: String,
    /// baseboard product ("ROG STRIX B550-F GAMING")
    pub board: String,
    /// a TPM device is present
    pub tpm: bool,
    /// the TPM's manufacturer id as Windows' TPM task recorded it ("INTC" = 0x494E5443, AMD's fTPM
    /// "AMD\0" = 0x414D4400); undocumented registry copy, None when missing
    pub tpm_maker: Option<u32>,
    /// UEFI firmware (not legacy BIOS)
    pub uefi: bool,
    pub secure_boot_on: bool,
    /// the Secure Boot platform key is a vendor test key (PKfail); None when it couldn't be read
    /// (the variable needs admin rights)
    pub pk_test: Option<bool>,
    /// Intel ME / CSME firmware version ("16.1.38.2676"), empty when Intel's ME driver isn't there
    pub me: String,
    /// HKLM\SYSTEM\CurrentControlSet\Control\SecureBoot\Servicing (None: key missing)
    pub sb_servicing: Option<SbServicing>,
    pub nics: Vec<Dev>,
    pub disks: Vec<Drive>,
    /// Windows gave no list of drives: that none of them matches then says nothing
    pub disks_unread: bool,
    pub gpus: Vec<Card>,
    /// Windows build number (26100 = 24H2)
    pub build: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Dev {
    pub name: String,
    /// instance id, e.g. PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043&REV_03\...
    pub id: String,
    pub driver: String,
}

#[derive(Clone, Debug, Default)]
pub struct Card {
    /// as the hardware page shows it ("NVIDIA GeForce RTX 5070", twins numbered)
    pub name: String,
    /// "PCI\VEN_10DE&DEV_2F04&SUBSYS_…&REV_A1" from DXGI
    pub pci: String,
    /// NVIDIA's driver version ("621.47")
    pub nv_driver: Option<String>,
    /// the ROP count GPU-Z shows for this card, while it runs (`gpuz::card`)
    pub rops: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct Drive {
    pub model: String,
    pub firmware: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SbServicing {
    /// UEFICA2023Status: NotStarted / InProgress / Updated
    pub status: String,
    /// UEFICA2023Error: 0 = success, else the first error
    pub error: Option<u32>,
    /// ConfidenceLevel ("High Confidence", "Temporarily Paused" …)
    pub confidence: String,
}

/// Whole translated sentences side by side: no space between them in Chinese and Japanese.
fn sentences(v: &[String]) -> String {
    v.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(if matches!(crate::i18n::current(), "zh-CN" | "zh-TW" | "ja") { "" } else { " " })
}

fn entry(id: &str, area: &str, title: &str, source: &str, url: &str) -> Known {
    Known { id: id.into(), state: "none".into(), area: area.into(), title: title.into(), source: source.into(), url: url.into(), ..Default::default() }
}

impl Known {
    fn set(mut self, state: &str, device: String, detail: String, how: &[String]) -> Self {
        self.state = state.into();
        self.device = device;
        self.detail = detail;
        self.how = if state == "bad" { how.to_vec() } else { vec![] };
        self
    }
}

/// "REV_03" → 3 from a PCI instance or hardware id.
fn pci_rev(id: &str) -> Option<u32> {
    let up = id.to_ascii_uppercase();
    let i = up.find("&REV_")?;
    u32::from_str_radix(up.get(i + 5..i + 7)?, 16).ok()
}

fn pci_is(id: &str, ven_dev: &str) -> bool {
    id.to_ascii_uppercase().starts_with(&format!("PCI\\{ven_dev}&"))
}

/// SMBIOS BIOS date "11/29/2025" (or "11/29/25") as (year, month, day).
pub fn bios_date(s: &str) -> Option<(u32, u32, u32)> {
    let p: Vec<u32> = s.trim().split('/').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    let [m, d, y] = p[..] else { return None };
    // SMBIOS before 2.3 allowed two digits: "12/31/99" is 1999
    let y = match y {
        0..=79 => 2000 + y,
        80..=99 => 1900 + y,
        _ => y,
    };
    ((1..=12).contains(&m) && (1..=31).contains(&d) && y >= 1990).then_some((y, m, d))
}

/// The socket named in SMBIOS's socket text ("AM4", "AM5", "sTRX4" …), or None when the board
/// writes something else there ("CPU 1", "P0"): then the CPU model decides.
fn named_socket(f: &Facts) -> Option<String> {
    let s = f.socket.to_ascii_uppercase();
    ["AM4", "AM5", "AM3", "TR4", "STRX", "SP3", "SP5", "SP6", "FP", "FT", "FL"].iter().find(|x| s.contains(*x)).map(|x| x.to_string())
}

/// Ryzen desktop on socket AM4 (Zen to Zen 3, APUs included).
fn amd_am4(f: &Facts) -> bool {
    if !f.amd || f.mobile {
        return false;
    }
    match named_socket(f) {
        Some(s) => s == "AM4",
        None => matches!((f.family, f.model), (0x17, 0x01 | 0x08 | 0x11 | 0x18 | 0x60 | 0x71) | (0x19, 0x21 | 0x50)),
    }
}

/// Ryzen desktop on socket AM5 (Ryzen 7000 / 8000G / 9000).
fn amd_am5(f: &Facts) -> bool {
    if !f.amd || f.mobile {
        return false;
    }
    match named_socket(f) {
        Some(s) => s == "AM5",
        None => matches!((f.family, f.model), (0x19, 0x61 | 0x75) | (0x1A, 0x44)),
    }
}

// ------------------------------------------------------------------ processors

/// "i5" and whether it is a K model, from "Intel(R) Core(TM) i5-14600KF".
fn core_line(name: &str) -> Option<(&str, bool)> {
    let word = name.split_whitespace().find(|w| ["i3-", "i5-", "i7-", "i9-"].iter().any(|p| w.starts_with(p)))?;
    Some((&word[..2], word.contains('K')))
}

/// A desktop chip with Vmin shift: 13th/14th gen on the Raptor Lake die (CPUID model 0xB7), but only an i9, an
/// i7 or an i5 K. Intel names the i5 without K and the i3 as not affected (update of September 2024), and the
/// die alone doesn't tell: an i5-14400 is made from either one.
pub(crate) fn vmin_chip(family: u32, model: u32, mobile: bool, name: &str) -> bool {
    family == 6 && model == 0xB7 && !mobile && core_line(name).is_some_and(|(line, k)| matches!(line, "i7" | "i9") || line == "i5" && k)
}

/// Intel 13th/14th gen desktop: Vmin shift. The tips already warn about old microcode
/// (`tips::vmin_affected`), so this entry makes no tip of its own.
fn intel_vmin(f: &Facts) -> Known {
    let mut k = entry(
        "8c1e2f40",
        &tr!("处理器"),
        &tr!("13/14 代酷睿桌面处理器：电压过高导致逐渐损坏（Vmin Shift，“缩缸”）"),
        "Intel",
        "https://www.intel.com/content/www/us/en/support/articles/000102331/processors.html",
    );
    k.own_tip = true;
    if !(f.intel && vmin_chip(f.family, f.model, f.mobile, &f.cpu_name)) {
        // the same generation, so its owner may have read about it
        if f.intel && f.family == 6 && matches!(f.model, 0xB7 | 0xBF) && !f.mobile && core_line(&f.cpu_name).is_some_and(|c| matches!(c, ("i3", _) | ("i5", false))) {
            return k.set("ok", f.cpu_name.clone(), tr!("Intel 说，13/14 代桌面处理器里不带 K 的 i5 和 i3 不受这个问题影响。"), &[]);
        }
        return k;
    }
    let dev = match f.microcode {
        Some(v) => tr!("{cpu} · 微码 {mc}", cpu = f.cpu_name, mc = format!("0x{v:X}")),
        None => f.cpu_name.clone(),
    };
    let how = [tr!("到主板官网下载最新 BIOS（要求微码 0x12F 或更新），刷完后选择 Intel 默认设置（Intel Default Settings）")];
    match f.microcode {
        Some(v) if v >= 0x12F => k.set("fixed", dev, tr!("微码已包含 Intel 对这个问题的修复（0x12F 或更新）。修复只能防止继续损坏：之前就已经不稳定的处理器，Intel 延长了 2 年保修。"), &[]),
        Some(v) if v >= 0x12B => k.set("bad", dev, tr!("0x12B 修复了主要问题，Intel 之后的 0x12F 又修了长时间低负载运行时的电压问题。"), &how),
        Some(_) => k.set("bad", dev, tr!("Intel 确认 13/14 代桌面处理器在旧微码下会因电压过高逐渐损坏，表现为游戏闪退、解压报错、蓝屏，越用越严重。修复都在新 BIOS 里。"), &how),
        None => k.set("unknown", dev, tr!("读不到微码版本，无法判断是否已经修复"), &[]),
    }
}

// ------------------------------------------------------------------ board firmware

/// Microsoft's 2011 Secure Boot certificates expired on 2026-06-24 (KEK CA 2011), 2026-06-27 (UEFI
/// CA 2011) and 2026-10-19 (Windows Production PCA 2011). Windows Update replaces them with the 2023
/// ones in stages; `Servicing\UEFICA2023Status` is the state Microsoft says to read (Updated when
/// done, a missing key = not started), WindowsUEFICA2023Capable is "reference only": the 13900KS
/// reads 2 there with status NotStarted. With Secure Boot off Microsoft calls the update not
/// applicable. A PC without it still starts and gets Windows updates, but no new boot manager,
/// DB or DBX updates.
fn secure_boot_2023(f: &Facts) -> Known {
    let k = entry(
        "6a2d9e13",
        &tr!("主板固件"),
        &tr!("安全启动的微软 2011 版证书已在 2026 年过期，要换成 2023 版"),
        &tr!("微软（KB5062713）"),
        "https://support.microsoft.com/en-us/topic/secure-boot-certificate-updates-guidance-for-it-professionals-and-organizations-e2b43f9f-b424-42df-bc6a-8476db65ab2f",
    );
    if !f.uefi {
        return k;
    }
    let sb = f.sb_servicing.clone().unwrap_or_else(|| SbServicing { status: "NotStarted".into(), ..Default::default() });
    let status = if sb.status.is_empty() { "NotStarted".to_string() } else { sb.status.clone() };
    let dev = if f.secure_boot_on { tr!("安全启动已开启 · 证书更新状态 {status}", status) } else { tr!("安全启动已关闭 · 证书更新状态 {status}", status) };
    if status.eq_ignore_ascii_case("Updated") {
        return k.set("fixed", dev, tr!("已经换成 2023 版证书和新的启动管理器"), &[]);
    }
    if !f.secure_boot_on {
        return k.set("ok", dev, tr!("安全启动关着，微软说这时不需要更新证书。以后要打开安全启动的话，打开之后再来看这一项。"), &[]);
    }
    if status.eq_ignore_ascii_case("InProgress") {
        return k.set("unknown", dev, tr!("Windows 正在更换证书，一般要再重启一两次，之后再来看这一项"), &[]);
    }
    let mut d = vec![tr!("微软的 2011 版安全启动证书已在 2026 年 6 月到 10 月陆续过期。电脑照常开机、照常收 Windows 更新，但收不到启动管理器和安全启动的安全更新（修补开机阶段的新漏洞）。Windows 更新会分批把证书换成 2023 版，这台电脑还没换。")];
    let mut how = vec![tr!("在「Windows 更新」页装完所有更新并重启：新证书由 Windows 更新分批推送")];
    if let Some(e) = sb.error.filter(|e| *e != 0) {
        d.push(tr!("上次更换出错（错误码 {code}），多半是主板固件不接受。", code = format!("0x{e:X}")));
    }
    let refused = sb.confidence.to_ascii_lowercase().contains("paused") || sb.error.is_some_and(|e| e != 0);
    if refused {
        how.push(tr!("到主板官网更新 BIOS：微软对这种情况的建议是先装主板厂商的新固件"));
    } else {
        how.push(tr!("主板厂商的新 BIOS 也常带有 2023 版证书，可以顺便看看主板官网"));
    }
    let mut k = k.set("bad", dev, sentences(&d), &how);
    // Windows Update brings the new certificates to most PCs by itself, in stages, so while it is
    // still Microsoft's turn the tip is information; a warning once the update failed or paused
    k.mild = !refused;
    k
}

/// PKfail (CVE-2024-8105, CERT/CC VU#455367): the platform key is a firmware vendor's test key whose
/// private half has leaked, so anyone can sign what Secure Boot trusts. Only a firmware update from
/// the board or PC maker fixes it.
/// Intel's chipset firmware advisories for CSME 16.1 (600 / 700 series chipsets, 12th–14th gen
/// desktops), each with the first fixed version from its "Versions Before" column: INTEL-SA-01280
/// (2025-08-12) 16.1.38, INTEL-SA-01315 (2026-02-10) 16.1.40, INTEL-SA-01372 (2026-08-11, rev. 1.1
/// of 2026-09-09) 16.1.42. On consumer firmware every one of them needs a local privileged user
/// (the network ones in 01280 / 01315 are in AMT / Standard Manageability, which consumer boards
/// don't run), so the entry is `mild`. The fix comes only from the board maker: a BIOS that names
/// the ME version, or a separate ME update tool. Add the next advisory's row here (first fixed
/// 16.1 patch, advisory, its date); the BIOS card (`bios::fixes`) lists them one by one.
pub(crate) const CSME_161: &[(u32, &str, &str)] = &[(38, "INTEL-SA-01280", "2025-08-12"), (40, "INTEL-SA-01315", "2026-02-10"), (42, "INTEL-SA-01372", "2026-08-11")];

/// The patch number of an ME 16.1 firmware version ("16.1.38.2676" -> 38).
pub(crate) fn csme_161_patch(me: &str) -> Option<u32> {
    let v: Vec<u32> = me.trim().split('.').map(|x| x.trim().parse().unwrap_or(u32::MAX)).collect();
    match v[..] {
        [16, 1, patch, ..] if patch != u32::MAX => Some(patch),
        _ => None,
    }
}

fn intel_csme(f: &Facts) -> Known {
    let mut k = entry(
        "5a0e7c31",
        &tr!("主板固件"),
        &tr!("Intel 600/700 系列芯片组的管理引擎固件（ME 16.1）：安全漏洞"),
        &tr!("Intel（安全公告 INTEL-SA-01280 / 01315 / 01372）"),
        "https://www.intel.com/content/www/us/en/security-center/advisory/intel-sa-01372.html",
    );
    k.mild = true;
    let Some(patch) = csme_161_patch(&f.me) else { return k };
    let dev = tr!("ME 固件 {v}", v = f.me.trim());
    let (fix, newest, _) = CSME_161[CSME_161.len() - 1];
    let open: Vec<&str> = CSME_161.iter().filter(|(p, ..)| patch < *p).map(|(_, a, _)| *a).collect();
    if open.is_empty() {
        return k.set("fixed", dev, tr!("已包含 Intel 到 {adv} 为止公布的修复（16.1.{fix} 或更新）", adv = newest, fix), &[]);
    }
    k.set(
        "bad",
        dev,
        tr!("Intel 在 {adv} 里公布了芯片组管理引擎（ME）固件的安全漏洞，16.1.{fix} 起才全部修复。这些漏洞要先在这台电脑上拿到管理员权限才能利用，危害有限；修复只能随主板厂商的 BIOS 或 ME 固件更新一起装。", adv = open.join(" / "), fix),
        &[
            tr!("到主板官网看各版 BIOS 更新说明里写的 Intel ME 版本，刷上 ME 是 16.1.{fix} 或更新的 BIOS", fix),
            tr!("有的主板厂商还单独提供 Intel ME 固件更新工具，也可以用它"),
            tr!("官网还没有这么新的固件的话，等下次更新 BIOS 时一起装"),
        ],
    )
}

fn pkfail(f: &Facts) -> Known {
    let k = entry(
        "39e7d4a1",
        &tr!("主板固件"),
        &tr!("PKfail：主板把“测试用”的安全启动密钥当成了正式密钥"),
        &tr!("CERT/CC（漏洞 VU#455367）"),
        "https://kb.cert.org/vuls/id/455367",
    );
    if !f.uefi {
        return k;
    }
    let dev = f.bios.clone();
    match f.pk_test {
        Some(true) => k.set(
            "bad",
            dev,
            tr!("这块主板的安全启动平台密钥是 BIOS 供应商的测试密钥（证书名里写着 DO NOT TRUST 或 DO NOT SHIP）。这种测试密钥的私钥已经公开泄露，攻击者可以用它签出安全启动会信任的恶意启动程序。"),
            &[tr!("到主板或电脑厂商官网更新 BIOS：只有厂商的新固件能换掉这把密钥"), tr!("没有新 BIOS 的话，联系厂商并提供漏洞编号 CVE-2024-8105")],
        ),
        Some(false) => k.set("ok", dev, tr!("平台密钥不是测试密钥"), &[]),
        None => k.set("unknown", dev, tr!("要以管理员身份运行才能读取主板的平台密钥"), &[]),
    }
}

/// AMD PA-410: intermittent stutter with the CPU's firmware TPM on Windows 10/11 (fTPM transactions
/// in the board's SPI flash), fixed in AGESA 1.2.0.7 BIOSes from May 2022 (most AM4 boards had one
/// by mid-June 2022, many as beta). A BIOS dated before May 2022 lacks it; one from September 2022
/// on is taken to have it. A discrete TPM (another manufacturer id) is not affected.
fn amd_ftpm_stutter(f: &Facts) -> Known {
    let k = entry(
        "d4b0e2a7",
        &tr!("主板固件"),
        &tr!("AMD fTPM：Windows 10/11 下间歇性卡顿（画面、声音短暂停住）"),
        &tr!("AMD（支持文章 PA-410）"),
        "https://www.amd.com/en/resources/support-articles/faqs/PA-410.html",
    );
    const AMD_TPM: u32 = 0x414D_4400; // "AMD\0"
    if !amd_am4(f) || !f.tpm || f.tpm_maker.is_some_and(|m| m != AMD_TPM) {
        return k;
    }
    let dev = tr!("{cpu} · BIOS {bios}", cpu = f.cpu_name, bios = f.bios);
    let guess = if f.tpm_maker.is_none() { tr!("（按处理器内置的 fTPM 判断；用独立 TPM 模块的电脑不受影响）") } else { String::new() };
    match f.bios_date {
        None => k.set("unknown", dev, tr!("读不到 BIOS 日期，无法判断"), &[]),
        Some((y, m, _)) if (y, m) < (2022, 5) => k.set(
            "bad",
            dev,
            sentences(&[tr!("AMD 确认：开着处理器内置的 fTPM（Windows 11 要求的 TPM）时，部分锐龙电脑会间歇性卡顿。修复在 AGESA 1.2.0.7 或更新的 BIOS 里，2022 年 5 月起陆续发布；这台电脑的 BIOS 比它早。"), guess]),
            &[tr!("到主板官网更新 BIOS（说明里写着 AGESA 1.2.0.7 或更新的版本）"), tr!("用 BitLocker 加密的话，先备份恢复密钥再更新 BIOS")],
        ),
        Some((y, m, _)) if (y, m) < (2022, 9) => k.set("unknown", dev, tr!("这个 BIOS 发布在 AMD 修复前后。看主板官网上这个 BIOS 的说明，AGESA 是 1.2.0.7 或更新就已经修复。"), &[]),
        _ => k.set("fixed", dev, tr!("BIOS 是 2022 年 9 月以后的，一般已包含 AMD 的修复（AGESA 1.2.0.7 或更新）"), &[]),
    }
}

/// The board's chipset is one of AMD's 500 series (X570 / B550 / A520), from the product name
/// (`guide::amd_chipset_of`, which also reads names written without spaces, "B550MPRO").
fn amd_500_board(f: &Facts) -> bool {
    crate::guide::amd_chipset_of(&f.board).is_some_and(|(c, _)| ["X570", "B550", "A520"].contains(&c))
}

/// AMD (official r/Amd posts, Feb / Mar 2021): USB dropouts, USB 2.0 audio crackling and USB / PCIe
/// Gen 4 trouble on 500-series boards, fixed in AGESA 1.2.0.2 (beta BIOSes from early April 2021).
fn amd_usb_500(f: &Facts) -> Known {
    let k = entry(
        "7c5e1b39",
        &tr!("主板固件"),
        &tr!("AMD 500 系列主板：USB 设备断开重连、USB 声卡爆音"),
        &tr!("AMD（官方 Reddit 账号的公告）"),
        "https://www.reddit.com/r/Amd/comments/m2wqkf/updated_agesa_coming_for_intermittent_usb/",
    );
    if !amd_am4(f) || !amd_500_board(f) {
        return k;
    }
    let dev = tr!("{board} · BIOS {bios}", board = f.board, bios = f.bios);
    match f.bios_date {
        None => k.set("unknown", dev, tr!("读不到 BIOS 日期，无法判断"), &[]),
        Some((y, m, _)) if (y, m) < (2021, 4) => k.set(
            "bad",
            dev,
            tr!("AMD 确认 500 系列主板会出现 USB 设备断开重连、USB 声卡爆音等问题，修复在 AGESA 1.2.0.2 或更新的 BIOS 里，2021 年 4 月起发布；这台电脑的 BIOS 比它早。"),
            &[tr!("到主板官网更新 BIOS（说明里写着 AGESA 1.2.0.2 或更新的版本）")],
        ),
        Some((y, m, _)) if (y, m) < (2021, 7) => k.set("unknown", dev, tr!("这个 BIOS 发布在 AMD 修复前后。看主板官网上这个 BIOS 的说明，AGESA 是 1.2.0.2 或更新就已经修复。"), &[]),
        _ => k.set("fixed", dev, tr!("BIOS 是 2021 年 7 月以后的，一般已包含 AMD 的修复（AGESA 1.2.0.2 或更新）"), &[]),
    }
}

/// AMD's statement of 2023-04-27: AM5 boards that set the SoC voltage above 1.3 V (by hand or with
/// EXPO) could burn Ryzen 7000 chips; new BIOSes cap it at 1.3 V (MSI's from 2023-04-28). Any BIOS
/// dated before 2023-04-28 predates the cap.
fn amd_am5_soc(f: &Facts) -> Known {
    let k = entry(
        "f2a93c06",
        &tr!("主板固件"),
        &tr!("AM5 早期 BIOS：SoC 电压过高，可能烧坏锐龙 7000"),
        &tr!("AMD（给 Tom's Hardware 的官方声明）"),
        "https://www.tomshardware.com/news/amd-issues-follow-up-statement-on-ryzen-burnout-issues-limits-soc-voltages",
    );
    if !amd_am5(f) {
        return k;
    }
    let dev = tr!("{cpu} · BIOS {bios}", cpu = f.cpu_name, bios = f.bios);
    match f.bios_date {
        None => k.set("unknown", dev, tr!("读不到 BIOS 日期，无法判断"), &[]),
        Some(d) if d < (2023, 4, 28) => k.set(
            "bad",
            dev,
            tr!("AMD 确认：早期 AM5 主板（尤其开着 EXPO 内存超频时）会把 SoC 电压设到 1.3 V 以上，可能把锐龙 7000 烧坏。2023 年 4 月底起的 BIOS 把它限制在 1.3 V 以内；这台电脑的 BIOS 比它早。"),
            &[tr!("尽快到主板官网更新 BIOS"), tr!("更新之前先关掉 EXPO，也不要手动加 SoC 电压")],
        ),
        _ => k.set("fixed", dev, tr!("BIOS 晚于 AMD 加上 1.3 V 上限的时间（2023 年 4 月底）"), &[]),
    }
}

// ------------------------------------------------------------------ graphics

/// The GeForce RTX 50 model number in a card name ("NVIDIA GeForce RTX 5070 Ti" → "5070 TI").
fn rtx50(name: &str) -> Option<String> {
    let n = name.to_uppercase();
    // "NVIDIA RTX 5000 Ada Generation" is a workstation card of the Ada generation
    if !n.contains("GEFORCE") {
        return None;
    }
    let r = n.split("RTX ").nth(1)?;
    let digits: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() != 4 || !digits.starts_with('5') {
        return None;
    }
    Some(if r[4..].trim_start().starts_with("TI") { format!("{digits} TI") } else { digits })
}

/// NVIDIA driver 572.60 (2025-02-27) release notes, fixed general bugs: "[GeForce RTX 50 series]
/// Various black screen issues [5088957] [5100062] [5089089]". Board makers' VBIOS updates carry
/// the same fix; the driver covers cards without one.
fn rtx50_black(f: &Facts) -> Known {
    let k = entry(
        "1f9d5a63",
        &tr!("显卡"),
        &tr!("RTX 50 系列早期驱动：各种黑屏"),
        &tr!("NVIDIA（572.60 驱动的更新说明）"),
        "https://us.download.nvidia.com/Windows/572.60/572.60-win11-win10-release-notes.pdf",
    );
    let Some(g) = f.gpus.iter().find(|g| rtx50(&g.name).is_some()) else { return k };
    match &g.nv_driver {
        None => k.set("unknown", g.name.clone(), tr!("读不到 NVIDIA 驱动版本，无法判断"), &[]),
        Some(v) => {
            let dev = tr!("{name} · 驱动 {v}", name = g.name, v);
            if ver_lt(v, "572.60") {
                k.set(
                    "bad",
                    dev,
                    tr!("NVIDIA 在 572.60 驱动里修复了 RTX 50 系列的多种黑屏问题，这台电脑的驱动比它旧。"),
                    &[tr!("到「驱动更新」页或 NVIDIA 官网把显卡驱动更新到最新")],
                )
            } else {
                k.set("fixed", dev, tr!("驱动已包含 NVIDIA 的修复（572.60 或更新）"), &[])
            }
        }
    }
}

/// NVIDIA's statement to the press (Feb 2025): under 0.5 % of RTX 5090 / 5090 D / 5070 Ti (later
/// also 5080) desktop cards shipped with fewer ROPs, ~4 % slower; the board maker replaces them.
/// No documented NVML / NVAPI call gives the ROP count, so a listed card is decided by the count GPU-Z
/// publishes while it runs (`gpuz.rs`; 96 on the 9950X PC's MSI RTX 5070 Ti, 2026-12-19), else it is
/// "unknown" with how to check in GPU-Z; laptops weren't affected according to NVIDIA.
fn rtx50_rops(f: &Facts) -> Known {
    let k = entry(
        "8b26f0e4",
        &tr!("显卡"),
        &tr!("RTX 5090 / 5080 / 5070 Ti：少数显卡出厂就缺 ROP 单元，性能低约 4%"),
        &tr!("NVIDIA（Tom's Hardware 报道的官方声明）"),
        "https://www.tomshardware.com/pc-components/gpus/nvidia-explains-the-missing-rops-defective-silicon-in-0-5-percent-of-rtx-5090-and-5070-ti-gpus",
    );
    let desktop: Vec<(&Card, String)> = f.gpus.iter().filter(|g| !g.name.to_uppercase().contains("LAPTOP")).filter_map(|g| Some((g, rtx50(&g.name)?))).collect();
    if let Some((g, m)) = desktop.iter().find(|(_, m)| ["5090", "5080", "5070 TI"].contains(&m.as_str())) {
        let rops = match m.as_str() {
            "5090" => 176,
            "5080" => 112,
            _ => 96,
        };
        return match g.rops {
            Some(n) if n >= rops => k.set("ok", g.name.clone(), tr!("GPU-Z 读到这张卡有 {n} 个 ROP，是完整的数量（{rops}）", n, rops), &[]),
            Some(n) => k.set(
                "bad",
                g.name.clone(),
                tr!("GPU-Z 读到这张卡只有 {n} 个 ROP，这款卡应该是 {rops}：就是 NVIDIA 确认的缺 ROP 的那批，性能低约 4%。", n, rops),
                &[tr!("联系卖家或显卡厂商换货，告诉他们 GPU-Z 的“ROPs/TMUs”一栏只有 {n}（应为 {rops}）", n, rops)],
            ),
            None => k.set(
                "unknown",
                g.name.clone(),
                tr!("NVIDIA 确认不到 0.5% 的这几款显卡出厂就少了 ROP 单元，可以找显卡厂商换货。本软件自己读不到 ROP 数量：开着 GPU-Z 时点“重新读取”，就会读 GPU-Z 显示的数量；也可以在 GPU-Z 看“ROPs/TMUs”一栏，这张卡应该是 {rops}，比它少就联系卖家或显卡厂商。", rops),
                &[],
            ),
        };
    }
    match desktop.first() {
        Some((g, _)) => k.set("ok", g.name.clone(), tr!("NVIDIA 公布的受影响型号里没有这张卡"), &[]),
        None => k,
    }
}

/// AMD (to the press, Jan 2023): the vapour chamber of a limited number of made-by-AMD RX 7900 XTX
/// reference cards throttles at a 110 °C hotspot; AMD replaces them. The reference card reports
/// SUBSYS 0E3B1002 (OpenRGB's id list); no id tells the bad batches apart, so this is "unknown"
/// with what to watch.
fn rx7900xtx_ref(f: &Facts) -> Known {
    let k = entry(
        "4d71c8b9",
        &tr!("显卡"),
        &tr!("AMD 公版 RX 7900 XTX：部分散热器（均热板）有缺陷，热点温度到 110 °C 降频"),
        &tr!("AMD（Tom's Hardware 报道的官方声明）"),
        "https://www.tomshardware.com/news/amd-faulty-thermal-solution-7900-xtx-throttling",
    );
    let Some(g) = f.gpus.iter().find(|g| g.pci.to_ascii_uppercase().starts_with("PCI\\VEN_1002&DEV_744C&SUBSYS_0E3B1002")) else { return k };
    k.set(
        "unknown",
        g.name.clone(),
        tr!("这是 AMD 自己生产的公版卡。AMD 确认其中少量的散热器有缺陷，满载时热点温度会到 110 °C 并降频，可以找 AMD 保修更换。看不出这张是不是有问题的那批：玩游戏时在「实时监控」里看“热点温度”，经常到 110 °C 就联系 AMD 保修。"),
        &[],
    )
}

// ------------------------------------------------------------------ drives

/// What one firmware entry says about one drive. `problem` decides where the disk page shows the
/// text (a problem or a note); `state` is the entry's state ("bad" also for a WD 2 TB drive on an
/// older Windows: it crashes once 24H2 is installed).
pub(crate) struct SsdHit {
    pub id: &'static str,
    pub state: &'static str,
    pub problem: bool,
    pub text: String,
}

const SSD_980PRO: &str = "5f0b7a21";
const SSD_990PRO_HEALTH: &str = "9d3c6e14";
const SSD_990PRO_LOST: &str = "a7c43e2d";
const SSD_WD_HMB: &str = "2b7e91c5";
const SSD_INTEL_D3: &str = "c8e52b74";

/// Intel D3-S4510 / D3-S4610 1.92 / 3.84 TB (Microsoft KB 4499612).
const INTEL_D3_MODELS: &[&str] = &["SSDSC2KB019T8", "SSDSC2KB038T8", "SSDSC2KG019T8", "SSDSC2KG038T8"];

/// Firmware with a defect the maker confirmed, for one drive (model and firmware as Windows or the
/// drive's identify data give them). Used by the disk page (`disk::firmware_issue`) and the entries
/// below:
/// - Samsung 980 PRO 3B2QGXA7: drives die / turn read-only, fixed in 5B2QGXA7 (Feb 2023; 4B was
///   not affected either). The first character counts up within one firmware line.
/// - Samsung 990 PRO 0B2QJXD7: health drops fast (fixed Feb 2023); 990 PRO before 7B2QJXD7:
///   "intermittent non-recognition and blue screen issue" (Samsung's firmware page, Sept 2025).
///   Only the B2QJXD7 line (1 / 2 TB); the 4 TB drive has its own line (B8QJXD7).
/// - WD SN770 / SN580 / SN5000 2 TB: blue screens on Windows 11 24H2 and later (Host Memory
///   Buffer), fixed in 731130WD / 281050WD / 291020WD (Oct 2024). Firmware "731100WD" counts up in
///   its first six digits.
/// - Intel D3-S4510 / D3-S4610 1.92 / 3.84 TB on XCV10100: stop responding after ~1,700 idle
///   power-on hours (Microsoft KB 4499612), fixed in XCV10110.
pub(crate) fn ssd_firmware(model: &str, fw: &str, size: u64, build: u32) -> Vec<SsdHit> {
    let m = model.to_lowercase();
    let fw = fw.trim().to_uppercase();
    let mut out = vec![];
    if fw.is_empty() {
        return out;
    }
    let hit = |id, state, problem, text| SsdHit { id, state, problem, text };
    if m.contains("980 pro") && fw.len() == 8 && fw.ends_with("B2QGXA7") {
        if fw == "3B2QGXA7" {
            out.push(hit(SSD_980PRO, "bad", true, tr!("固件 {fw} 有已知缺陷：健康度会异常快速下降，最后硬盘变成只读。{fix} 已修复：先备份，再用 Samsung Magician 升级固件", fw, fix = "5B2QGXA7")));
        } else if fw.as_bytes()[0] >= b'5' {
            out.push(hit(SSD_980PRO, "fixed", false, tr!("固件 {fw} 已修复早期固件 {bad} 的已知缺陷", fw, bad = "3B2QGXA7")));
        }
    }
    if m.contains("990 pro") && fw.len() == 8 && fw.ends_with("B2QJXD7") {
        if fw == "0B2QJXD7" {
            out.push(hit(SSD_990PRO_HEALTH, "bad", true, tr!("固件 {fw} 有已知缺陷：健康度会异常快速下降，最后硬盘变成只读。{fix} 已修复：先备份，再用 Samsung Magician 升级固件", fw, fix = "1B2QJXD7")));
        } else {
            out.push(hit(SSD_990PRO_HEALTH, "fixed", false, tr!("固件 {fw} 已修复早期固件 {bad} 的已知缺陷", fw, bad = "0B2QJXD7")));
        }
        if fw.as_bytes()[0] < b'7' {
            out.push(hit(SSD_990PRO_LOST, "bad", true, tr!("固件 {fw} 偶尔会认不到盘、蓝屏，三星在 {fix} 修复了：先备份，再用 Samsung Magician 升级固件", fw, fix = "7B2QJXD7")));
        } else {
            out.push(hit(SSD_990PRO_LOST, "fixed", false, tr!("固件 {fw} 已包含三星对偶尔认不到盘、蓝屏的修复", fw)));
        }
    }
    let two_tb = (1_900_000_000_000..2_100_000_000_000).contains(&size);
    for (name, fix) in [("sn770", 731130u32), ("sn580", 281050), ("sn5000", 291020)] {
        if !two_tb || !m.contains(name) || !fw.ends_with("WD") || fw.len() != 8 {
            continue;
        }
        let Ok(v) = fw[..6].parse::<u32>() else { break };
        if v / 1000 != fix / 1000 {
            break; // another firmware line
        }
        if v >= fix {
            out.push(hit(SSD_WD_HMB, "fixed", false, tr!("固件 {fw} 已包含 WD 对 24H2 蓝屏的修复", fw)));
            break;
        }
        let fix = format!("{fix}WD");
        out.push(if build >= 26100 {
            hit(SSD_WD_HMB, "bad", true, tr!("固件 {fw} 在 Windows 11 24H2 及更新版本上会随机蓝屏（主机内存缓冲 HMB 的问题）。{fix} 已修复：先备份，再用 WD Dashboard 升级固件", fw, fix))
        } else {
            hit(SSD_WD_HMB, "bad", false, tr!("升级到 Windows 11 24H2 之前，先把固件升级到 {fix}：{fw} 在 24H2 上会随机蓝屏", fw, fix))
        });
        break;
    }
    if INTEL_D3_MODELS.iter().any(|x| model.to_uppercase().contains(x)) {
        if fw == "XCV10100" {
            out.push(hit(SSD_INTEL_D3, "bad", true, tr!("固件 {fw} 累计空闲通电约 1700 小时后会停止响应，盘里的数据读不出来。{fix} 已修复：先备份，再用 Intel（现 Solidigm）的固件工具升级", fw, fix = "XCV10110")));
        } else {
            out.push(hit(SSD_INTEL_D3, "ok", false, String::new()));
        }
    }
    out
}

/// One SSD firmware entry over every drive whose model matches `names`.
fn ssd_entry(f: &Facts, mut k: Known, names: &[&str], two_tb_only: bool) -> Known {
    let hits: Vec<&Drive> = f.disks.iter().filter(|d| names.iter().any(|n| d.model.to_lowercase().contains(&n.to_lowercase()))).collect();
    if hits.is_empty() {
        if f.disks_unread {
            k.state = "unknown".into();
            k.detail = tr!("Windows 这次没有给出硬盘列表");
        }
        return k;
    }
    // the worst state over the drives: bad, then unknown, fixed, ok
    let rank = |s: &str| ["ok", "fixed", "unknown", "bad"].iter().position(|x| *x == s).unwrap_or(0);
    let mut state = "ok";
    let (mut devs, mut details) = (vec![], vec![]);
    for d in hits {
        let fw = d.firmware.trim();
        devs.push(if fw.is_empty() { d.model.clone() } else { tr!("{model} · 固件 {fw}", model = d.model, fw) });
        let two_tb = (1_900_000_000_000..2_100_000_000_000).contains(&d.size);
        if two_tb_only && !two_tb {
            details.push(tr!("{model}：只有 2 TB 的款式受影响", model = d.model));
            continue;
        }
        if fw.is_empty() {
            if rank(state) < rank("unknown") {
                state = "unknown";
            }
            details.push(tr!("{model}：读不到固件版本，无法判断", model = d.model));
            continue;
        }
        match ssd_firmware(&d.model, fw, d.size, f.build).into_iter().find(|h| h.id == k.id) {
            Some(h) => {
                if rank(h.state) > rank(state) {
                    state = h.state;
                }
                details.push(if h.text.is_empty() { tr!("固件 {fw} 不在受影响的版本里", fw) } else { h.text });
            }
            None => details.push(tr!("固件 {fw} 不在受影响的版本里", fw)),
        }
    }
    let how = if state == "bad" { k.how.clone() } else { vec![] };
    k.how = vec![];
    k.set(state, devs.join(" / "), details.join(" "), &how)
}

fn samsung_980pro(f: &Facts) -> Known {
    let mut k = entry(
        SSD_980PRO,
        &tr!("硬盘"),
        &tr!("三星 980 PRO：早期固件 3B2QGXA7 会让硬盘突然只读或损坏"),
        &tr!("三星（Tom's Hardware 报道的官方声明）"),
        "https://www.tomshardware.com/news/samsung-980-pro-ssd-failures-firmware-update",
    );
    k.how = vec![tr!("先备份数据"), tr!("用三星官方的 Samsung Magician 把固件升级到最新版")];
    ssd_entry(f, k, &["980 pro"], false)
}

fn samsung_990pro(f: &Facts) -> Known {
    let mut k = entry(
        SSD_990PRO_HEALTH,
        &tr!("硬盘"),
        &tr!("三星 990 PRO：首发固件 0B2QJXD7 的健康度会异常快速下降"),
        &tr!("三星（Tom's Hardware 报道）"),
        "https://www.tomshardware.com/news/samsung-990-pro-firmware-update-released-ssd-health",
    );
    k.how = vec![tr!("先备份数据"), tr!("用三星官方的 Samsung Magician 把固件升级到最新版")];
    ssd_entry(f, k, &["990 pro"], false)
}

fn samsung_990pro_lost(f: &Facts) -> Known {
    let mut k = entry(
        SSD_990PRO_LOST,
        &tr!("硬盘"),
        &tr!("三星 990 PRO：7B2QJXD7 之前的固件偶尔认不到盘、蓝屏"),
        &tr!("三星（固件下载页的更新说明）"),
        "https://semiconductor.samsung.com/consumer-storage/support/tools/",
    );
    k.how = vec![tr!("先备份数据"), tr!("用三星官方的 Samsung Magician 把固件升级到最新版")];
    ssd_entry(f, k, &["990 pro"], false)
}

fn wd_hmb(f: &Facts) -> Known {
    let mut k = entry(
        SSD_WD_HMB,
        &tr!("硬盘"),
        &tr!("WD SN770 / SN580 / SN5000 2 TB：Windows 11 24H2 上随机蓝屏"),
        &tr!("Western Digital（Tom's Hardware 报道）"),
        "https://www.tomshardware.com/pc-components/ssds/western-digital-releases-fix-for-windows-11-24h2-bsods-users-are-strongly-advised-to-update-their-ssd-firmware",
    );
    k.how = vec![tr!("先备份数据"), tr!("用 WD 官方的 WD Dashboard 把固件升级到最新版")];
    ssd_entry(f, k, &["sn770", "sn580", "sn5000"], true)
}

fn intel_d3(f: &Facts) -> Known {
    let mut k = entry(
        SSD_INTEL_D3,
        &tr!("硬盘"),
        &tr!("Intel D3-S4510 / S4610 1.92 / 3.84 TB：通电约 1700 小时后停止响应"),
        &tr!("微软（KB 4499612）"),
        "https://learn.microsoft.com/en-us/troubleshoot/windows-server/backup-and-storage/intel-ssd-d3-s4510-s4610-series-1-dot-92-3-dot-84-tb-drives-unresponsive",
    );
    k.how = vec![tr!("先备份数据"), tr!("用 Solidigm（原 Intel 固态硬盘部门）官网的固件工具把固件升级到 XCV10110 或更新")];
    ssd_entry(f, k, INTEL_D3_MODELS, false)
}

// ------------------------------------------------------------------ network

/// "2.1.3.3" < "2.1.3.15", part by part.
fn ver_lt(a: &str, b: &str) -> bool {
    let p = |s: &str| s.split('.').map(|x| x.trim().parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (x, y) = (p(a), p(b));
    for i in 0..x.len().max(y.len()) {
        let (u, v) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if u != v {
            return u < v;
        }
    }
    false
}

/// Intel I225 v1 (B1 stepping, PCI revision 01): Intel's specification update 621661, erratum 2.1.
/// v1 needs at least 8 bytes between incoming packets where IEEE allows 5 at 2.5 Gbit/s, so with
/// some switches and routers packets drop and the link falls to 1–10 Mbit/s; "resolved with I225
/// v2". Intel's own INF names revision 01 "I225-V", 02 "(2) I225-V", 03 "(3) I225-V" (the
/// datasheet calls v3 the B3 stepping). The 13900KS has (3) I225-V, REV_03. That B3 fixed other
/// drops is said only on forums and in the press, so revision 02 and 03 count as not affected by
/// this erratum and nothing more.
fn intel_i225_v1(f: &Facts) -> Known {
    let k = entry(
        "4e8a0d37",
        &tr!("网卡"),
        &tr!("Intel I225 第一版（B1）：2.5G 速率下丢包，速度掉到很低"),
        &tr!("Intel（I225 规格更新，勘误 2.1）"),
        "https://cdrdv2-public.intel.com/621661/621661-Intel%C2%AE%20Ethernet%20Controller%20I225-Public%20External%20Specification%20Update-v1.2.pdf",
    );
    let hits: Vec<(&Dev, u32)> = f.nics.iter().filter(|d| ["VEN_8086&DEV_15F2", "VEN_8086&DEV_15F3"].iter().any(|x| pci_is(&d.id, x))).filter_map(|d| Some((d, pci_rev(&d.id)?))).collect();
    let Some(&(d, rev)) = hits.iter().min_by_key(|(_, r)| *r) else { return k };
    let dev = format!("{} · REV_{rev:02X}", d.name);
    if rev == 1 {
        k.set(
            "bad",
            dev,
            tr!("这是 I225 的第一版芯片。Intel 确认它和部分交换机、路由器连在 2.5G 速率时会丢包，速度掉到 1–10 Mbps；第二版起的芯片已经修复，旧芯片只能绕开。"),
            &[tr!("把 Intel 网卡驱动更新到最新（1.0.0.30 以上的驱动配合主板厂商的网卡固件 NVM 1.38 以上，出问题时会自动降到 1 Gbps）"), tr!("或者在设备管理器 → 这块网卡 → 属性 → 高级 → 速度和双工，固定为 1.0 Gbps 全双工"), tr!("一定要用 2.5G 的话，只能换一块网卡（比如 PCIe 网卡）")],
        )
    } else {
        k.set("ok", dev, tr!("这是 I225 的第 {v} 版芯片，Intel 说这个问题从第 2 版起已经修复。", v = rev), &[])
    }
}

/// Intel I226 (device 125B LM / 125C V / 125D IT / 5503 LMvP): random drops for a few seconds,
/// reproduced by Intel on 700-series boards (pinned Intel community post, 2023-02-03), fixed by NVM
/// 2.22 from the board maker plus driver 2.1.3.15 (Windows 11 line) / 1.1.4.42 (Windows 10 line),
/// after which EEE can be on again (Intel, 2023-12-04). The NVM version isn't readable here, so a
/// current driver counts as fixed with that caveat in the text.
///
/// The Device Manager names in both entries' steps ("Speed & Duplex" → "1.0 Gbps Full Duplex",
/// "Energy Efficient Ethernet") are Intel's own, from the [Strings.*] tables of its I225 / I226
/// INF (2.1.5.15, read on the 13900KS 2026-12-17): zh-CN 速度和双工 / 1.0 Gbps 全双工 / 节能以太网,
/// and so on for zh-TW, de, es, fr, it, ja, ko, pt-BR; it has no Russian table, so Russian Windows
/// shows the English names and the Russian text keeps them. The EEE setting (*EEE) is only in the
/// INF's I226 install sections: an I225 has none, which is why only the I226 entry mentions it.
fn intel_i226_drops(f: &Facts) -> Known {
    let k = entry(
        "b31f6c92",
        &tr!("网卡"),
        &tr!("Intel I226：随机断网几秒"),
        &tr!("Intel（官方社区公告）"),
        "https://community.intel.com/t/intel-r-ethernet-contoller-i226-v-connection-drop-for-a-few-seconds/111386?page=2#post_38",
    );
    let Some(d) = f.nics.iter().find(|d| ["VEN_8086&DEV_125B", "VEN_8086&DEV_125C", "VEN_8086&DEV_125D", "VEN_8086&DEV_5503"].iter().any(|x| pci_is(&d.id, x))) else { return k };
    let dev = if d.driver.is_empty() { d.name.clone() } else { tr!("{name} · 驱动 {v}", name = d.name, v = d.driver) };
    let fix = match d.driver.split('.').next() {
        Some("2") => "2.1.3.15",
        Some("1") => "1.1.4.42",
        _ => return k.set("unknown", dev, tr!("读不到 Intel 网卡驱动的版本，无法判断"), &[]),
    };
    if ver_lt(&d.driver, fix) {
        k.set(
            "bad",
            dev,
            tr!("Intel 确认 I226 会随机断网几秒，修复要两样：驱动 {fix} 或更新，加上主板厂商发布的网卡固件 NVM 2.22。这台电脑的驱动还是修复之前的版本。", fix),
            &[tr!("到「驱动更新」页或主板官网把 Intel 网卡驱动更新到 {fix} 以上", fix), tr!("到主板官网看有没有 I226 网卡固件（NVM）更新"), tr!("更新之前可以先在设备管理器 → 这块网卡 → 属性 → 高级里关掉“节能以太网（EEE）”，这是 Intel 给的临时办法")],
        )
    } else {
        k.set("fixed", dev, tr!("驱动已是 Intel 修复后的版本。修复的另一半是网卡固件 NVM 2.22，随主板厂商的更新发布，本软件读不到它的版本：还会断网的话，到主板官网找网卡固件更新。"), &[])
    }
}

/// INTEL-SA-00473 (FragAttacks, 2021-05-11): Wi-Fi drivers before 22.30.0.11 (AX2xx / 9xxx /
/// Killer), 20.70.21.2 (8265 / 8260) and 19.51.33.1 (7265 rev D / 3165 / 3168). Matched by the model
/// number in the device name (Intel's INF names, the same in every language). The 13900KS's AX201
/// runs 24.90.0.3.
fn intel_fragattacks(f: &Facts) -> Known {
    let k = entry(
        "e07a4b58",
        &tr!("无线网卡"),
        &tr!("Intel 无线网卡旧驱动：FragAttacks 安全漏洞"),
        &tr!("Intel（安全公告 INTEL-SA-00473）"),
        "https://www.intel.com/content/www/us/en/security-center/advisory/intel-sa-00473.html",
    );
    const MODELS: &[(&str, &str)] = &[
        ("AX210", "22.30.0.11"), ("AX201", "22.30.0.11"), ("AX200", "22.30.0.11"), ("AX1675", "22.30.0.11"), ("AX1650", "22.30.0.11"), ("1550", "22.30.0.11"),
        ("9560", "22.30.0.11"), ("9462", "22.30.0.11"), ("9461", "22.30.0.11"), ("9260", "22.30.0.11"),
        ("8265", "20.70.21.2"), ("8260", "20.70.21.2"), ("7265", "19.51.33.1"), ("3165", "19.51.33.1"), ("3168", "19.51.33.1"),
    ];
    // Killer cards add a letter to Intel's model: "Killer(R) Wi-Fi 6E AX1675x 160MHz", "AX1650i", "1550s"
    let model_word = |w: &str, m: &str| w == m || w.strip_prefix(m).is_some_and(|r| matches!(r, "X" | "I" | "S" | "W"));
    let hit = f.nics.iter().filter(|d| pci_is(&d.id, "VEN_8086")).find_map(|d| {
        let n = d.name.to_ascii_uppercase();
        MODELS.iter().find(|(m, _)| n.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| model_word(w, m))).map(|&(_, fix)| (d, fix))
    });
    let Some((d, fix)) = hit else { return k };
    if d.driver.is_empty() {
        return k.set("unknown", d.name.clone(), tr!("读不到驱动版本，无法判断"), &[]);
    }
    let dev = tr!("{name} · 驱动 {v}", name = d.name, v = d.driver);
    if ver_lt(&d.driver, fix) {
        k.set(
            "bad",
            dev,
            tr!("2021 年公开的 Wi-Fi 漏洞：同一个无线网络里的攻击者可以往你的连接里塞进伪造的数据。Intel 在驱动 {fix} 里修复了，这台电脑的驱动比它旧。", fix),
            &[tr!("到「驱动更新」页或 Intel 官网把无线网卡驱动更新到最新")],
        )
    } else {
        k.set("fixed", dev, tr!("驱动已包含 Intel 的修复（{fix} 或更新）", fix), &[])
    }
}

/// Every check, in the order the window lists them.
const CHECKS: &[fn(&Facts) -> Known] = &[
    intel_vmin,
    amd_am5_soc,
    amd_ftpm_stutter,
    amd_usb_500,
    secure_boot_2023,
    pkfail,
    intel_csme,
    rtx50_black,
    rtx50_rops,
    rx7900xtx_ref,
    samsung_980pro,
    samsung_990pro,
    samsung_990pro_lost,
    wd_hmb,
    intel_d3,
    intel_i225_v1,
    intel_i226_drops,
    intel_fragattacks,
];

pub fn check(f: &Facts) -> Vec<Known> {
    CHECKS.iter().map(|c| c(f)).collect()
}

// ------------------------------------------------------------------ gathering

/// What `check` needs beyond the hardware report: network adapters, drives with firmware, the
/// Secure Boot servicing state. ~0.1 s, no admin rights needed.
#[derive(Default)]
pub struct Devices {
    pub nics: Vec<Dev>,
    pub disks: Vec<Drive>,
    pub disks_unread: bool,
    pub sb: Option<SbServicing>,
    pub tpm_maker: Option<u32>,
    pub pk_test: Option<bool>,
}

pub fn devices() -> Devices {
    use windows::Win32::Devices::DeviceAndDriverInstallation::GUID_DEVCLASS_NET;
    let nics = crate::system::class_devices(&GUID_DEVCLASS_NET)
        .into_iter()
        .filter(|d| d.id.to_ascii_uppercase().starts_with("PCI\\"))
        .map(|d| Dev { name: d.name, id: d.id, driver: d.version })
        .collect();
    let tpm_maker = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Services\TPM\WMI").and_then(|k| k.get_value::<u32, _>("TaskManufacturerId")).ok();
    let drives = drives().inspect_err(|e| crate::util::log(&format!("drives for the known defects: {e}")));
    Devices { nics, disks_unread: drives.is_err(), disks: drives.unwrap_or_default(), sb: sb_servicing(), tpm_maker, pk_test: pk_is_test_key() }
}

/// PKfail (CVE-2024-8105): is the platform key a firmware vendor's test key, whose private half has
/// leaked ("DO NOT TRUST - AMI Test PK")? Reads the UEFI variable PK, which needs the system-
/// environment privilege: only the elevated app gets an answer. A missing PK (setup mode) is no
/// test key.
fn pk_is_test_key() -> Option<bool> {
    use windows::core::w;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ENVVAR_NOT_FOUND, HANDLE, LUID};
    use windows::Win32::Security::{AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, SE_SYSTEM_ENVIRONMENT_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::Win32::System::WindowsProgramming::GetFirmwareEnvironmentVariableW;
    if !crate::util::is_admin() {
        return None;
    }
    unsafe {
        // enabling a privilege the admin token already holds changes nothing outside this process
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok).ok()?;
        let mut luid = LUID::default();
        let ok = LookupPrivilegeValueW(None, SE_SYSTEM_ENVIRONMENT_NAME, &mut luid).is_ok() && {
            let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            AdjustTokenPrivileges(tok, false, Some(&tp), 0, None, None).is_ok()
        };
        let _ = CloseHandle(tok);
        if !ok {
            return None;
        }
        let mut buf = vec![0u8; 16 * 1024];
        let n = GetFirmwareEnvironmentVariableW(w!("PK"), w!("{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}"), Some(buf.as_mut_ptr().cast()), buf.len() as u32);
        if n == 0 {
            return (GetLastError() == ERROR_ENVVAR_NOT_FOUND).then_some(false);
        }
        Some(test_key(&buf[..n as usize]))
    }
}

/// The certificate's subject names a test key: AMI's "DO NOT TRUST - AMI Test PK" and the "DO NOT
/// SHIP" keys Binarly found.
fn test_key(pk: &[u8]) -> bool {
    [b"DO NOT TRUST".as_slice(), b"DO NOT SHIP".as_slice()].iter().any(|m| pk.windows(m.len()).any(|w| w == *m))
}

fn drives() -> Result<Vec<Drive>, String> {
    let rows = crate::system::wmi_query(&crate::system::wmi()?, "SELECT Index, Model, FirmwareRevision, Size, InterfaceType FROM Win32_DiskDrive")?;
    Ok(rows
        .iter()
        .map(|r| {
            let s = |k: &str| crate::system::var_str(r.get(k));
            // NVMe: the controller's own firmware revision (Windows' copy can be empty or garbled),
            // picked the same way as on the disk page
            let controller = s("Index").parse::<i64>().ok().and_then(crate::disk::nvme_identify).map(|(fw, _)| fw);
            let firmware = crate::disk::pick_firmware(&s("FirmwareRevision"), controller.as_deref());
            Drive { model: s("Model"), firmware, size: s("Size").parse().unwrap_or(0) }
        })
        .filter(|d| !d.model.is_empty())
        .collect())
}

fn sb_servicing() -> Option<SbServicing> {
    let k = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Control\SecureBoot\Servicing").ok()?;
    Some(SbServicing {
        status: k.get_value::<String, _>("UEFICA2023Status").unwrap_or_default(),
        error: k.get_value::<u32, _>("UEFICA2023Error").ok(),
        confidence: k.get_value::<String, _>("ConfidenceLevel").unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[Known], state: &str) -> Vec<String> {
        v.iter().filter(|k| k.state == state).map(|k| k.id.clone()).collect()
    }

    /// Without a list of drives no firmware entry may say "not on this PC".
    #[test]
    fn unread_drives_are_unknown() {
        let v = check(&Facts { disks_unread: true, build: 26100, ..Default::default() });
        for id in [SSD_980PRO, SSD_990PRO_HEALTH, SSD_990PRO_LOST, SSD_WD_HMB, SSD_INTEL_D3] {
            let k = v.iter().find(|k| k.id == id).unwrap();
            assert!(k.state == "unknown" && !k.detail.is_empty(), "{id}: {} {}", k.state, k.detail);
        }
        assert!(ids(&check(&Facts { build: 26100, ..Default::default() }), "unknown").iter().all(|id| ![SSD_980PRO, SSD_WD_HMB].contains(&id.as_str())));
    }

    /// Read-only: the list as it stands on this PC, and what it was judged from.
    /// cargo test --lib live_known -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_known() {
        let d = devices();
        println!("nics {:#?}\ndisks {:#?}\nsecure boot servicing {:?}\ntpm maker {:x?} pk test key {:?}", d.nics, d.disks, d.sb, d.tpm_maker, d.pk_test);
        for k in crate::hw::info().known {
            println!("[{}] {} {} | {} | {} | {}", k.state, k.id, k.title, k.device, k.detail, k.how.join(" / "));
        }
    }

    #[test]
    fn helpers() {
        assert_eq!(pci_rev(r"PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043&REV_03\6&1A2B"), Some(3));
        assert_eq!(pci_rev(r"PCI\VEN_8086&DEV_7AF0&SUBSYS_00748086&REV_11\3&11583659&0&A3"), Some(0x11));
        assert!(pci_is(r"pci\ven_8086&dev_15f3&subsys_0", "VEN_8086&DEV_15F3"));
        assert_eq!(bios_date("11/29/2025"), Some((2025, 11, 29)));
        assert_eq!(bios_date("04/01/21"), Some((2021, 4, 1)));
        assert_eq!(bios_date("2025-11-29"), None);
    }

    #[test]
    fn ids_are_unique_and_hex() {
        let all = check(&Facts::default());
        let mut seen = std::collections::HashSet::new();
        for k in &all {
            assert!(k.id.len() == 8 && k.id.chars().all(|c| c.is_ascii_hexdigit()), "{}", k.id);
            assert!(seen.insert(k.id.clone()), "duplicate id {}", k.id);
            assert_eq!(k.state, "none", "{} fires on an empty PC", k.id);
            assert!(k.url.starts_with("https://"), "{}", k.id);
        }
    }

    #[test]
    fn raptor_lake_microcode() {
        let f = |mc| Facts { intel: true, family: 6, model: 0xB7, microcode: mc, cpu_name: "Intel Core i9-13900KS".into(), ..Default::default() };
        // this PC: 0x12F
        let k = intel_vmin(&f(Some(0x12F)));
        assert_eq!(k.state, "fixed");
        assert!(k.device.contains("0x12F"), "{}", k.device);
        assert_eq!(intel_vmin(&f(Some(0x12B))).state, "bad");
        assert_eq!(intel_vmin(&f(Some(0x104))).state, "bad");
        assert_eq!(intel_vmin(&f(None)).state, "unknown");
        // HX laptop chips on the same die: not affected according to Intel
        assert_eq!(intel_vmin(&Facts { mobile: true, ..f(Some(0x104)) }).state, "none");
        // what Intel says is not affected, on either die: the i5 without K and the i3
        let named = |model, name: &str| intel_vmin(&Facts { model, cpu_name: name.into(), ..f(Some(0x129)) }).state;
        for (model, name) in [(0xB7, "Intel(R) Core(TM) i5-14400"), (0xB7, "Intel(R) Core(TM) i5-14600"), (0xBF, "13th Gen Intel(R) Core(TM) i5-13400F"), (0xBF, "Intel(R) Core(TM) i3-14100")] {
            assert_eq!(named(model, name), "ok", "{name}");
        }
        for name in ["13th Gen Intel(R) Core(TM) i5-13600K", "Intel(R) Core(TM) i5-14600KF", "Intel(R) Core(TM) i7-14700", "Intel(R) Core(TM) i9-14900F"] {
            assert_eq!(named(0xB7, name), "bad", "{name}");
        }
        assert_eq!(named(0xB7, "Intel(R) Xeon(R) E-2488"), "none");
    }

    fn nic(name: &str, id: &str, driver: &str) -> Facts {
        Facts { nics: vec![Dev { name: name.into(), id: id.into(), driver: driver.into() }], ..Default::default() }
    }

    #[test]
    fn network() {
        // this PC: (3) I225-V, REV_03, driver 2.1.5.15; Wi-Fi 6 AX201 24.90.0.3
        let pc = Facts {
            nics: vec![
                Dev { name: "Intel(R) Wi-Fi 6 AX201 160MHz".into(), id: r"PCI\VEN_8086&DEV_7AF0&SUBSYS_00748086&REV_11\3&11583659&0&A3".into(), driver: "24.90.0.3".into() },
                Dev { name: "Intel(R) Ethernet Controller (3) I225-V".into(), id: r"PCI\VEN_8086&DEV_15F3&SUBSYS_87D21043&REV_03\0".into(), driver: "2.1.5.15".into() },
            ],
            ..Default::default()
        };
        let all = check(&pc);
        assert_eq!(ids(&all, "ok"), ["4e8a0d37"]);
        assert_eq!(ids(&all, "fixed"), ["e07a4b58"]);
        assert!(ids(&all, "bad").is_empty());
        let i225 = |rev: &str| intel_i225_v1(&nic("Intel(R) Ethernet Controller I225-V", &format!(r"PCI\VEN_8086&DEV_15F3&SUBSYS_86721043&REV_{rev}\0"), "1.0.1.4"));
        assert_eq!(i225("01").state, "bad");
        assert_eq!(i225("02").state, "ok");
        // I226-V before and after Intel's fix, both driver lines
        let i226 = |v: &str| intel_i226_drops(&nic("Intel(R) Ethernet Controller I226-V", r"PCI\VEN_8086&DEV_125C&SUBSYS_88671043&REV_04\0", v)).state;
        assert_eq!(i226("2.1.3.3"), "bad");
        assert_eq!(i226("2.1.3.15"), "fixed");
        assert_eq!(i226("2.1.5.15"), "fixed");
        assert_eq!(i226("1.1.4.41"), "bad");
        assert_eq!(i226("1.1.4.42"), "fixed");
        assert_eq!(i226(""), "unknown");
        // FragAttacks: an AX200 on a 2020 driver, an 8265 on its own line
        let wifi = |name: &str, v: &str| intel_fragattacks(&nic(name, r"PCI\VEN_8086&DEV_2723&SUBSYS_00848086&REV_1A\0", v)).state;
        assert_eq!(wifi("Intel(R) Wi-Fi 6 AX200 160MHz", "22.10.0.7"), "bad");
        assert_eq!(wifi("Intel(R) Wi-Fi 6 AX200 160MHz", "22.30.0.11"), "fixed");
        assert_eq!(wifi("Intel(R) Dual Band Wireless-AC 8265", "20.70.21.2"), "fixed");
        assert_eq!(wifi("Intel(R) Dual Band Wireless-AC 8265", "20.70.16.4"), "bad");
        // a BE200 isn't in the advisory
        assert_eq!(wifi("Intel(R) Wi-Fi 7 BE200 320MHz", "23.60.0.7"), "none");
        // Killer names carry a letter after Intel's model (BD790i, 2026-12-18: 24.60.0.3)
        assert_eq!(wifi("Killer(R) Wi-Fi 6E AX1675x 160MHz Wireless Network Adapter (210NGW)", "24.60.0.3"), "fixed");
        assert_eq!(wifi("Killer(R) Wi-Fi 6 AX1650i 160MHz Wireless Network Adapter (201NGW)", "22.10.0.7"), "bad");
        assert_eq!(wifi("Killer(R) Wireless-AC 1550s Wireless Network Adapter (9560NGW)", "22.30.0.11"), "fixed");
        assert!(ver_lt("2.1.3.3", "2.1.3.15") && !ver_lt("2.1.3.15", "2.1.3.15") && !ver_lt("24.90.0.3", "22.30.0.11"));
    }

    #[test]
    fn board_firmware() {
        let am4 = |board: &str, date: (u32, u32, u32)| Facts {
            amd: true,
            family: 0x19,
            model: 0x21,
            cpu_name: "AMD Ryzen 7 5800X3D 8-Core Processor".into(),
            socket: "AM4".into(),
            board: board.into(),
            bios_date: Some(date),
            bios: "American Megatrends International, LLC. 2803 (04/27/2022)".into(),
            tpm: true,
            uefi: true,
            ..Default::default()
        };
        // fTPM stutter: before May 2022 / in between / later; a discrete TPM (Infineon "IFX") isn't affected
        assert_eq!(amd_ftpm_stutter(&am4("TUF GAMING X570-PLUS", (2022, 4, 27))).state, "bad");
        assert_eq!(amd_ftpm_stutter(&am4("TUF GAMING X570-PLUS", (2022, 6, 1))).state, "unknown");
        assert_eq!(amd_ftpm_stutter(&am4("TUF GAMING X570-PLUS", (2024, 1, 1))).state, "fixed");
        assert_eq!(amd_ftpm_stutter(&Facts { tpm_maker: Some(0x4946_5800), ..am4("TUF GAMING X570-PLUS", (2021, 1, 1)) }).state, "none");
        assert_eq!(amd_ftpm_stutter(&Facts { tpm_maker: Some(0x414D_4400), ..am4("TUF GAMING X570-PLUS", (2021, 1, 1)) }).state, "bad");
        assert_eq!(amd_ftpm_stutter(&Facts { tpm: false, ..am4("TUF GAMING X570-PLUS", (2021, 1, 1)) }).state, "none");
        // 500-series USB: B550 / X570 / "B550M", not a B450
        assert_eq!(amd_usb_500(&am4("ROG STRIX B550-F GAMING", (2021, 1, 15))).state, "bad");
        assert_eq!(amd_usb_500(&am4("MAG B550M MORTAR (MS-7C94)", (2021, 5, 1))).state, "unknown");
        assert_eq!(amd_usb_500(&am4("X570 AORUS ELITE", (2022, 1, 1))).state, "fixed");
        assert_eq!(amd_usb_500(&am4("B450 TOMAHAWK MAX", (2021, 1, 15))).state, "none");
        // a model written without spaces still names its chipset
        assert_eq!(amd_usb_500(&am4("B550MPRO-VDH (MS-7C95)", (2021, 1, 15))).state, "bad");
        // a board that writes "CPU 1" as the socket: the model decides
        assert_eq!(amd_usb_500(&Facts { socket: "CPU 1".into(), ..am4("B550 AORUS PRO", (2021, 1, 15)) }).state, "bad");
        // AM5 SoC voltage cap from 2023-04-28; SMBIOS socket text empty: the CPU model decides
        let am5 = |date| Facts { amd: true, family: 0x19, model: 0x61, cpu_name: "AMD Ryzen 7 7800X3D 8-Core Processor".into(), bios_date: Some(date), uefi: true, ..Default::default() };
        assert_eq!(amd_am5_soc(&am5((2023, 4, 5))).state, "bad");
        assert_eq!(amd_am5_soc(&am5((2023, 4, 28))).state, "fixed");
        assert_eq!(amd_am5_soc(&Facts { mobile: true, ..am5((2023, 1, 1)) }).state, "none");
        assert_eq!(amd_ftpm_stutter(&am5((2022, 1, 1))).state, "none");
        // the 13900KS: Intel, AMD checks don't apply
        let intel = Facts { intel: true, family: 6, model: 0xB7, socket: "LGA1700".into(), board: "ROG STRIX Z690-A GAMING WIFI D4".into(), uefi: true, tpm: true, bios_date: Some((2025, 11, 29)), ..Default::default() };
        assert!([amd_am5_soc(&intel), amd_ftpm_stutter(&intel), amd_usb_500(&intel)].iter().all(|k| k.state == "none"));
    }

    #[test]
    fn secure_boot() {
        let pc = |on: bool, status: &str, error: Option<u32>, confidence: &str| Facts {
            uefi: true,
            secure_boot_on: on,
            sb_servicing: Some(SbServicing { status: status.into(), error, confidence: confidence.into() }),
            ..Default::default()
        };
        // the 13900KS: Secure Boot off, NotStarted
        assert_eq!(secure_boot_2023(&pc(false, "NotStarted", None, "High Confidence")).state, "ok");
        assert_eq!(secure_boot_2023(&pc(true, "Updated", None, "")).state, "fixed");
        assert_eq!(secure_boot_2023(&pc(true, "InProgress", None, "")).state, "unknown");
        let k = secure_boot_2023(&pc(true, "NotStarted", Some(0x8007_0015), "Temporarily Paused"));
        assert_eq!(k.state, "bad");
        assert!(k.detail.contains("0x80070015") && k.how.len() == 2, "{k:?}");
        // no Servicing key: not started
        let k = secure_boot_2023(&Facts { uefi: true, secure_boot_on: true, ..Default::default() });
        assert!(k.state == "bad" && k.mild, "not started yet, nothing failed: information");
        assert!(!secure_boot_2023(&pc(true, "NotStarted", Some(0x8007_0015), "Temporarily Paused")).mild, "refused: a warning");
        assert_eq!(secure_boot_2023(&Facts::default()).state, "none");
        // PKfail
        assert!(test_key(b"\x30\x82..CN=DO NOT TRUST - AMI Test PK..") && !test_key(b"CN=ASUSTeK MotherBoard PK Certificate"));
        assert_eq!(pkfail(&Facts { uefi: true, pk_test: Some(true), ..Default::default() }).state, "bad");
        assert_eq!(pkfail(&Facts { uefi: true, pk_test: None, ..Default::default() }).state, "unknown");
    }

    #[test]
    fn chipset_firmware() {
        let me = |v: &str| intel_csme(&Facts { intel: true, me: v.into(), ..Default::default() });
        // this PC: ASUS BIOS 4505 carries 16.1.38.2676; BIOS 4601 / 4701 16.1.40.2765
        let k = me("16.1.38.2676");
        assert!(k.state == "bad" && k.mild && k.detail.contains("INTEL-SA-01315 / INTEL-SA-01372") && !k.detail.contains("01280"), "{k:?}");
        assert!(k.how[0].contains("16.1.42"), "{k:?}");
        assert!(me("16.1.40.2765").detail.starts_with("Intel 在 INTEL-SA-01372 里"));
        assert_eq!(me("16.1.35.2557").state, "bad");
        assert_eq!(me("16.1.42.3001").state, "fixed");
        assert_eq!(me("16.1.50.1000").state, "fixed");
        // other branches and no ME driver: not this entry
        assert_eq!(me("15.0.45.2479").state, "none");
        assert_eq!(me("19.0.0.1854").state, "none");
        assert_eq!(me("").state, "none");
        assert_eq!(me("16.1").state, "none");
    }

    #[test]
    fn graphics() {
        let card = |name: &str, pci: &str, drv: Option<&str>| Facts { gpus: vec![Card { name: name.into(), pci: pci.into(), nv_driver: drv.map(String::from), rops: None }], ..Default::default() };
        // this PC: RTX 5070 on 621.47
        let pc = card("NVIDIA GeForce RTX 5070", r"PCI\VEN_10DE&DEV_2F04&SUBSYS_51701462&REV_A1", Some("621.47"));
        assert_eq!(rtx50_black(&pc).state, "fixed");
        assert_eq!(rtx50_rops(&pc).state, "ok");
        assert_eq!(rx7900xtx_ref(&pc).state, "none");
        assert_eq!(rtx50_black(&card("NVIDIA GeForce RTX 5080", "", Some("572.16"))).state, "bad");
        assert_eq!(rtx50_black(&card("NVIDIA GeForce RTX 4090", "", Some("572.16"))).state, "none");
        let k = rtx50_rops(&card("NVIDIA GeForce RTX 5070 Ti", "", Some("621.47")));
        assert!(k.state == "unknown" && k.detail.contains("96"), "{k:?}");
        // with GPU-Z's count: the 9950X PC's card has all 96, a short card is a defect
        let ti = |rops| Facts { gpus: vec![Card { rops: Some(rops), ..card("NVIDIA GeForce RTX 5070 Ti", "", Some("621.47")).gpus[0].clone() }], ..Default::default() };
        assert_eq!(rtx50_rops(&ti(96)).state, "ok");
        let short = rtx50_rops(&ti(88));
        assert!(short.state == "bad" && short.detail.contains("88") && short.detail.contains("96"), "{short:?}");
        assert!(rtx50_rops(&card("NVIDIA GeForce RTX 5090 D", "", None)).detail.contains("176"));
        assert_eq!(rtx50_rops(&card("NVIDIA GeForce RTX 5080 Laptop GPU", "", None)).state, "none");
        assert_eq!(rtx50(&"NVIDIA GeForce RTX 5060 Ti #2".to_string()).as_deref(), Some("5060 TI"));
        assert_eq!(rx7900xtx_ref(&card("AMD Radeon RX 7900 XTX", r"PCI\VEN_1002&DEV_744C&SUBSYS_0E3B1002&REV_C8", None)).state, "unknown");
        assert_eq!(rx7900xtx_ref(&card("AMD Radeon RX 7900 XTX", r"PCI\VEN_1002&DEV_744C&SUBSYS_471E1DA2&REV_C8", None)).state, "none");
    }

    #[test]
    fn ssd_firmware() {
        const TB2: u64 = 2_000_398_934_016;
        let pc = |model: &str, fw: &str, size: u64| Facts { disks: vec![Drive { model: model.into(), firmware: fw.into(), size }], build: 26100, ..Default::default() };
        assert_eq!(ids(&check(&pc("Samsung SSD 980 PRO 1TB", "3B2QGXA7", TB2 / 2)), "bad"), ["5f0b7a21"]);
        assert_eq!(ids(&check(&pc("Samsung SSD 980 PRO 1TB", "5B2QGXA7", TB2 / 2)), "fixed"), ["5f0b7a21"]);
        assert_eq!(ids(&check(&pc("Samsung SSD 990 PRO 2TB", "0B2QJXD7", TB2)), "bad"), ["9d3c6e14", "a7c43e2d"]);
        assert_eq!(ids(&check(&pc("Samsung SSD 990 PRO 2TB", "4B2QJXD7", TB2)), "bad"), ["a7c43e2d"]);
        assert_eq!(ids(&check(&pc("Samsung SSD 990 PRO 2TB", "8B2QJXD7", TB2)), "fixed"), ["9d3c6e14", "a7c43e2d"]);
        assert_eq!(ids(&check(&pc("Samsung SSD 990 PRO 2TB", "", TB2)), "unknown"), ["9d3c6e14", "a7c43e2d"]);
        // 4 TB: its own firmware line, not judged
        assert_eq!(ids(&check(&pc("Samsung SSD 990 PRO 4TB", "0B8QJXD7", TB2 * 2)), "ok"), ["9d3c6e14", "a7c43e2d"]);
        assert_eq!(ids(&check(&pc("INTEL SSDSC2KB019T8", "XCV10100", TB2)), "bad"), ["c8e52b74"]);
        assert_eq!(ids(&check(&pc("INTEL SSDSC2KB019T8", "XCV10132", TB2)), "ok"), ["c8e52b74"]);
        assert_eq!(ids(&check(&pc("WD_BLACK SN770 2TB", "731100WD", TB2)), "bad"), ["2b7e91c5"]);
        assert_eq!(ids(&check(&pc("WD_BLACK SN770 2TB", "731130WD", TB2)), "fixed"), ["2b7e91c5"]);
        // 1 TB: not affected, still listed so the owner sees it was checked
        assert_eq!(ids(&check(&pc("WD_BLACK SN770 1TB", "731100WD", TB2 / 2)), "ok"), ["2b7e91c5"]);
        // this PC's drive: nothing
        assert!(check(&pc("Netac NVMe SSD 1TB", "V0217A0", TB2 / 2)).iter().all(|k| k.state == "none"));
    }
}
