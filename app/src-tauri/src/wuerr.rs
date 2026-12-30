//! What Windows Update error codes mean, in plain Chinese, and which repair steps help.
//!
//! Step keys (the window turns them into buttons):
//!   reboot  先重启            retry   用本软件重试安装      reset    重置更新组件
//!   dism    DISM 修复组件存储  sfc     SFC 检查系统文件      cleanup  清理组件存储
//!   catalog 从微软官方目录直接安装                         space    清理 C 盘空间
//!   network 检查网络/代理      time    校准电脑时间          services 恢复被禁用的服务
//!   policy  检查更新策略        recovery 用 Windows 更新重装当前系统（保留文件和应用）
//!   drivers 先更新/卸载有问题的驱动   antivirus 暂时关闭第三方杀毒软件

use serde::Serialize;

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct ErrInfo {
    pub code: String,
    pub name: String,
    pub meaning: String,
    pub fix: String,
    pub steps: Vec<String>,
    /// "store" (component store), "cache" (download cache), "network", "reboot", "space",
    /// "policy", "upgrade", "na" (not applicable), "other"
    pub family: String,
}

/// (code, name, meaning, fix, steps, family); meaning and fix are translation keys (`tk!`).
struct E(u32, &'static str, &'static str, &'static str, &'static [&'static str], &'static str);

const STORE_FIX: &str = tk!("先用 DISM 修复组件存储，再重试安装；还不行就从微软官方目录下载完整安装包，用 DISM 直接装");

/// What to do about Defender's definitions that didn't go in (`for_definitions`).
const DEFINITIONS_FIX: &str = tk!("重启电脑后重试。Windows 每天也会自己更新几次病毒库，偶尔失败一次不用管");

/// What to do about a driver Windows Update couldn't install (`for_driver`).
const DRIVER_FIX: &str = tk!("到“驱动更新”页再装一次；还是不行，就到设备厂商或电脑厂商的官网下载驱动");

const TABLE: &[E] = &[
    // ---- component store / servicing (CBS)
    E(0x800F081F, "CBS_E_SOURCE_MISSING", tk!("安装这个更新需要的源文件在系统里找不到（组件存储缺文件或损坏）"), STORE_FIX, &["dism", "retry", "catalog", "recovery"], "store"),
    E(0x800F0831, "CBS_E_STORE_CORRUPTION", tk!("组件存储损坏：缺少之前某个更新的清单文件"), STORE_FIX, &["dism", "retry", "catalog", "recovery"], "store"),
    E(0x80073712, "ERROR_SXS_COMPONENT_STORE_CORRUPT", tk!("组件存储损坏，系统没法再往里装东西"), STORE_FIX, &["dism", "sfc", "retry", "catalog", "recovery"], "store"),
    E(0x8007371B, "ERROR_SXS_TRANSACTION_CLOSURE_INCOMPLETE", tk!("更新需要的系统组件不完整"), STORE_FIX, &["dism", "retry", "catalog"], "store"),
    E(0x80073701, "ERROR_SXS_ASSEMBLY_MISSING", tk!("缺少更新依赖的系统组件"), STORE_FIX, &["dism", "retry", "catalog"], "store"),
    E(0x80070490, "ERROR_NOT_FOUND", tk!("系统组件或更新记录缺失/损坏"), STORE_FIX, &["dism", "sfc", "retry", "catalog"], "store"),
    E(0x800F0988, "", tk!("增量更新文件对不上，常见于组件存储里旧版本文件太多"), tk!("先清理组件存储（不会删你的文件），再修复、重试"), &["cleanup", "dism", "retry", "catalog"], "store"),
    E(0x800F0900, "CBS_E_XML_PARSER_FAILURE", tk!("更新包里的清单读不出来（下载的文件可能坏了）"), tk!("重置更新组件让它重新下载；还不行就从微软官方目录直接装"), &["reset", "retry", "catalog"], "cache"),
    E(0x800F0922, "CBS_E_INSTALLERS_FAILED", tk!("更新里的安装步骤失败。常见原因：系统保留/EFI 分区空间不够、VPN 或代理挡住了连接、可选功能（如 .NET 3.5）装不上"), tk!("断开 VPN/代理后重启再试；不行再修复组件存储或从官方目录直接装"), &["reboot", "network", "dism", "catalog"], "store"),
    E(0x800F0823, "CBS_E_NEW_SERVICING_STACK_REQUIRED", tk!("需要先装新版的服务堆栈更新（SSU）"), tk!("先装其他可用更新（特别是服务堆栈更新），再装这个；或从官方目录下载（新版累积更新已自带 SSU）"), &["retry", "catalog"], "store"),
    E(0x800F081E, "CBS_E_NOT_APPLICABLE", tk!("这个更新不适用于这台电脑（版本/架构不对，或已经装了更新的版本）"), tk!("一般可以忽略"), &[], "na"),
    E(0x80092004, "CRYPT_E_NOT_FOUND", tk!("找不到更新的加密签名信息，通常是缺少前置的服务堆栈更新"), tk!("先装其他可用更新，再从官方目录直接装这个"), &["retry", "catalog"], "store"),
    // ---- download cache / agent
    E(0x80070002, "ERROR_FILE_NOT_FOUND", tk!("找不到更新需要的文件（下载缓存不完整）"), tk!("重置更新组件（清空下载缓存）后重试"), &["reset", "retry", "catalog"], "cache"),
    E(0x80070003, "ERROR_PATH_NOT_FOUND", tk!("找不到更新需要的文件夹（下载缓存不完整）"), tk!("重置更新组件后重试"), &["reset", "retry", "catalog"], "cache"),
    E(0x8007000D, "ERROR_INVALID_DATA", tk!("更新数据无效（下载缓存损坏）"), tk!("重置更新组件后重试"), &["reset", "retry", "catalog"], "cache"),
    E(0x80070057, "E_INVALIDARG", tk!("参数错误，通常是更新缓存或设置异常"), tk!("重置更新组件后重试"), &["reset", "retry"], "cache"),
    E(0x80246007, "WU_E_DM_NOTDOWNLOADED", tk!("更新没有下载完"), tk!("重置更新组件后重新下载"), &["reset", "retry"], "cache"),
    E(0x80246008, "WU_E_DM_FAILTOCONNECTTOBITS", tk!("连不上后台智能传输服务（BITS）"), tk!("恢复被禁用的服务并重置更新组件"), &["services", "reset", "retry"], "cache"),
    E(0x80240034, "WU_E_DOWNLOAD_FAILED", tk!("下载失败"), tk!("检查网络；再重置更新组件后重试"), &["network", "reset", "retry"], "cache"),
    E(0x80240022, "WU_E_ALL_UPDATES_FAILED", tk!("这一批更新全部失败了"), tk!("重置更新组件、修复组件存储后逐个重试"), &["reset", "dism", "retry"], "cache"),
    E(0x80240FFF, "WU_E_UNEXPECTED", tk!("Windows 更新内部出错"), tk!("重置更新组件后重试"), &["reset", "retry"], "cache"),
    E(0x8024200B, "WU_E_UH_INSTALLERFAILURE", tk!("更新自带的安装程序报错"), tk!("重置更新组件、修复组件存储；还不行从官方目录直接装"), &["reset", "dism", "retry", "catalog"], "cache"),
    E(0x8024200D, "WU_E_UH_NEEDANOTHERDOWNLOAD", tk!("还需要再下载一部分（要先装前置更新）"), tk!("先装其他可用更新再重试"), &["retry"], "cache"),
    E(0x80242016, "WU_E_UH_POSTREBOOTUNEXPECTEDSTATE", tk!("重启后更新的状态不对"), tk!("修复组件存储后重试"), &["dism", "retry", "catalog"], "store"),
    E(0x80242014, "WU_E_UH_POSTREBOOTSTILLPENDING", tk!("更新已经装了一半，要重启电脑才能完成"), tk!("重启电脑（重启时会显示“正在处理更新”，别关机）"), &["reboot"], "reboot"),
    // Not in wuerror.h (SDK 10.0.26100 ends at 0x80242026) nor on Microsoft Learn. BD790i,
    // 2026-12-18: recorded for the .NET Framework update KB5137282 a second after the servicing
    // stack had staged it, which then waited for the restart and was installed by it (Setup log).
    E(0x8024202A, "", tk!("Windows 更新的安装处理部分报的错，微软没有公开这个代码的含义。见过的情况：更新其实已经交给系统，重启电脑后就装好了"), tk!("先重启电脑，再检查一次更新：这个更新不在列表里了就是已经装好；还在的话再重置更新组件后重试"), &["reboot", "reset", "retry", "catalog"], "reboot"),
    E(0x80248007, "WU_E_DS_NODATA", tk!("更新数据库里缺数据"), tk!("重置更新组件后重试"), &["reset", "retry"], "cache"),
    E(0x8024000B, "WU_E_CALL_CANCELLED", tk!("操作被取消了"), tk!("直接重试"), &["retry"], "other"),
    E(0x800704C7, "ERROR_CANCELLED", tk!("操作被取消了"), tk!("直接重试"), &["retry"], "other"),
    E(0x8024001E, "WU_E_SERVICE_STOP", tk!("更新服务被停止，或系统正在关机"), tk!("稍后重试"), &["retry"], "other"),
    E(0x80240016, "WU_E_INSTALL_NOT_ALLOWED", tk!("别的安装正在进行，暂时不能装"), tk!("等它完成或重启后重试"), &["reboot", "retry"], "reboot"),
    E(0x80240017, "WU_E_NOT_APPLICABLE", tk!("这个更新不适用于这台电脑"), tk!("一般可以忽略"), &[], "na"),
    E(0x80240020, "WU_E_NO_INTERACTIVE_USER", tk!("需要有人登录着电脑才能装"), tk!("保持登录状态重试"), &["retry"], "other"),
    // ---- permissions, files in use, resources
    E(0x80070005, "E_ACCESSDENIED", tk!("权限不够，或被安全软件拦住了"), tk!("用管理员身份运行；暂时关掉第三方杀毒软件后重试"), &["antivirus", "reset", "retry"], "other"),
    E(0x80070020, "ERROR_SHARING_VIOLATION", tk!("文件被别的程序占用（常见是杀毒软件或备份软件）"), tk!("重启后重试，必要时暂时关掉杀毒软件"), &["reboot", "antivirus", "retry"], "other"),
    E(0x8007000E, "E_OUTOFMEMORY", tk!("内存不够"), tk!("关掉大程序或重启后重试"), &["reboot", "retry"], "other"),
    E(0x80070070, "ERROR_DISK_FULL", tk!("C 盘空间不够"), tk!("清理 C 盘（建议留 20 GB 以上）后重试"), &["space", "retry"], "space"),
    E(0x80070422, "ERROR_SERVICE_DISABLED", tk!("Windows 更新需要的服务被禁用了（常见于用过“禁止更新”工具）"), tk!("恢复这些服务的默认启动方式"), &["services", "retry"], "policy"),
    E(0x8007001F, "ERROR_GEN_FAILURE", tk!("设备没有响应（装驱动时常见）"), tk!("重启后重试"), &["reboot", "retry"], "other"),
    E(0x800705B4, "ERROR_TIMEOUT", tk!("操作超时"), tk!("检查网络，重置更新组件后重试"), &["network", "reset", "retry"], "network"),
    E(0x80070643, "ERROR_INSTALL_FAILURE", tk!("安装过程中出现致命错误。常见于 .NET、Defender 定义更新，或恢复分区（WinRE）空间不够"), tk!("重启后重试；不行从官方目录直接装"), &["reboot", "retry", "catalog"], "other"),
    E(0x80070241, "ERROR_INVALID_IMAGE_HASH", tk!("文件的数字签名对不上，可能是文件不完整，或者内容被改动过"), tk!("重启电脑后重试；反复出现的话，可能是内存或硬盘在损坏数据"), &["reboot", "reset", "retry", "catalog"], "other"),
    E(0x80070652, "ERROR_INSTALL_ALREADY_RUNNING", tk!("另一个安装程序正在运行"), tk!("等它完成或重启后重试"), &["reboot", "retry"], "reboot"),
    E(0x80070BC2, "ERROR_SUCCESS_REBOOT_REQUIRED", tk!("需要重启才能完成"), tk!("重启电脑"), &["reboot"], "reboot"),
    E(0x80070BC9, "ERROR_FAIL_REBOOT_REQUIRED", tk!("之前的更新还等着重启，重启前装不了新的"), tk!("先重启，再重试"), &["reboot", "retry"], "reboot"),
    E(0x8007045B, "ERROR_SHUTDOWN_IN_PROGRESS", tk!("系统正在关机或重启"), tk!("重启完成后重试"), &["reboot", "retry"], "reboot"),
    E(0x80070103, "ERROR_NO_MORE_ITEMS", tk!("驱动已经装过，或已有更合适的版本"), tk!("通常可以忽略"), &[], "na"),
    // ---- network
    E(0x80072EE2, "ERROR_INTERNET_TIMEOUT", tk!("连接微软服务器超时"), tk!("检查网络或代理后重试"), &["network", "retry"], "network"),
    E(0x80072EE7, "ERROR_INTERNET_NAME_NOT_RESOLVED", tk!("解析不了微软服务器地址（DNS 有问题）"), tk!("检查网络/DNS 设置"), &["network", "retry"], "network"),
    E(0x80072EFD, "ERROR_INTERNET_CANNOT_CONNECT", tk!("连不上微软服务器"), tk!("检查网络、代理和防火墙"), &["network", "retry"], "network"),
    E(0x80072EFE, "ERROR_INTERNET_CONNECTION_ABORTED", tk!("连接中途断了"), tk!("网络稳定后重试"), &["network", "retry"], "network"),
    E(0x80072F8F, "ERROR_INTERNET_SECURE_FAILURE", tk!("安全连接失败，最常见原因是电脑时间不对"), tk!("校准电脑时间后重试"), &["time", "network", "retry"], "network"),
    E(0x800B0109, "CERT_E_UNTRUSTEDROOT", tk!("证书不受信任（根证书没更新或电脑时间不对）"), tk!("校准时间后重试"), &["time", "retry"], "network"),
    E(0x8024402C, "WU_E_PT_WINHTTP_NAME_NOT_RESOLVED", tk!("代理或 DNS 设置有问题，找不到更新服务器"), tk!("检查代理设置（包括系统 WinHTTP 代理）"), &["network", "retry"], "network"),
    E(0x8024401C, "WU_E_PT_HTTP_STATUS_REQUEST_TIMEOUT", tk!("请求更新服务器超时"), tk!("网络稳定后重试"), &["network", "retry"], "network"),
    E(0x80244018, "WU_E_PT_HTTP_STATUS_FORBIDDEN", tk!("被代理或防火墙拒绝（403）"), tk!("检查代理和防火墙"), &["network"], "network"),
    E(0x80244019, "WU_E_PT_HTTP_STATUS_NOT_FOUND", tk!("服务器上找不到这个文件（404）"), tk!("重置更新组件后重试"), &["reset", "retry"], "cache"),
    E(0x80244022, "WU_E_PT_HTTP_STATUS_SERVICE_UNAVAIL", tk!("微软服务器暂时不可用（503）"), tk!("过一会儿再试"), &["retry"], "network"),
    E(0x8024402F, "WU_E_PT_ECP_SUCCEEDED_WITH_ERRORS", tk!("处理更新目录文件时出错（常被网络过滤或安全软件干扰）"), tk!("检查网络和安全软件，重置更新组件后重试"), &["network", "reset", "retry"], "network"),
    // ---- policy
    E(0x8024500C, "WU_E_REDIRECTOR_CONNECT_POLICY", tk!("连接 Windows 更新被系统策略阻止"), tk!("检查 Windows 更新策略（公司电脑请找管理员）"), &["policy"], "policy"),
    E(0x80240438, "WU_E_PT_ENDPOINT_UNREACHABLE", tk!("更新服务器连不上（网络或策略阻止）"), tk!("检查网络和 Windows 更新策略"), &["network", "policy"], "policy"),
    E(0x8024002E, "WU_E_WU_DISABLED", tk!("Windows 更新被策略禁用"), tk!("检查 Windows 更新策略"), &["policy"], "policy"),
    // ---- feature updates / upgrades
    E(0xC1900101, "", tk!("功能更新因为驱动问题被自动退回（常见：显卡、网卡、杀毒软件的驱动）"), tk!("先更新显卡/网卡驱动，卸载第三方杀毒软件，拔掉不必要的外设后再试"), &["drivers", "antivirus", "space"], "upgrade"),
    E(0xC1900208, "", tk!("有不兼容的软件挡住了升级"), tk!("卸载提示的不兼容软件（常见是旧版杀毒/虚拟化软件）"), &["antivirus"], "upgrade"),
    E(0xC1900200, "", tk!("这台电脑不满足升级的最低硬件要求"), tk!("无法通过 Windows 更新升级"), &[], "na"),
    E(0xC1900202, "", tk!("这台电脑不满足升级的最低硬件要求"), tk!("无法通过 Windows 更新升级"), &[], "na"),
    E(0xC1900107, "", tk!("上一次升级的清理还没完成"), tk!("重启电脑，并清理组件存储后再试"), &["reboot", "cleanup"], "reboot"),
    E(0xC190020E, "", tk!("磁盘空间不够升级"), tk!("清理 C 盘空间（建议 30 GB 以上）"), &["space"], "space"),
];

fn steps(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Explain an error code (HRESULT). Unknown codes get a best guess from the code's family
/// plus Windows' own description.
pub fn explain(code: u32) -> ErrInfo {
    let hex = format!("0x{code:08X}");
    if let Some(e) = TABLE.iter().find(|e| e.0 == code) {
        return ErrInfo {
            code: hex,
            name: e.1.into(),
            meaning: crate::i18n::t(e.2),
            fix: crate::i18n::t(e.3),
            steps: steps(e.4),
            family: e.5.into(),
        };
    }
    let sys = windows::core::HRESULT(code as i32).message().trim().to_string();
    let (meaning, fix, st, family): (&str, &str, &[&str], &str) = match code >> 16 {
        _ if code >> 8 == 0x80072E || code >> 8 == 0x80072F => (tk!("网络连接出错"), tk!("检查网络、代理和电脑时间后重试"), &["network", "time", "retry"], "network"),
        0x800F => (tk!("系统组件安装（CBS）出错，多半是组件存储有问题"), STORE_FIX, &["dism", "retry", "catalog", "recovery"], "store"),
        // wuerror.h: 0x80242xxx are the update handler's errors (WU_E_UH_*), the part that hands a
        // downloaded update to its installer; several of them are about a restart still pending
        0x8024 if code >> 12 == 0x80242 => (tk!("Windows 更新的安装处理部分出错"), tk!("先重启电脑再重试；不行再重置更新组件，或者从官方目录直接装"), &["reboot", "reset", "retry", "catalog"], "cache"),
        0x8024 => (tk!("Windows 更新程序本身出错"), tk!("重置更新组件后重试"), &["reset", "retry", "catalog"], "cache"),
        0x8007 if (code & 0xFFFF) >= 0x36B0 && (code & 0xFFFF) <= 0x3800 => (tk!("系统组件（SxS）出错"), STORE_FIX, &["dism", "sfc", "retry", "catalog"], "store"),
        0x8007 => (tk!("Windows 系统错误"), tk!("重启后重试；不行再重置更新组件、修复组件存储"), &["reboot", "reset", "dism", "retry"], "other"),
        0x8050 => (tk!("Microsoft Defender 自己报的错"), tk!("重启后重试"), &["reboot", "retry"], "other"),
        0xC190 => (tk!("功能更新/升级失败"), tk!("更新驱动、卸载第三方杀毒软件、清理空间后再试"), &["drivers", "antivirus", "space"], "upgrade"),
        _ => (tk!("未收录的错误代码"), tk!("按推荐顺序修复：重置更新组件 → 修复组件存储 → 重试 → 官方目录直接装"), &["reset", "dism", "retry", "catalog"], "other"),
    };
    // Windows' own description comes in the Windows display language
    let meaning = if sys.is_empty() {
        crate::i18n::t(meaning)
    } else {
        tr!("{meaning}（系统说明：{sys}）", meaning = crate::i18n::t(meaning), sys)
    };
    ErrInfo {
        code: hex,
        name: String::new(),
        meaning,
        fix: crate::i18n::t(fix),
        steps: steps(st),
        family: family.into(),
    }
}

/// The same error for a driver. Repairing the component store and installing a KB package change nothing
/// about a driver, and resetting the download cache only helps when the download was the trouble: an
/// installer's error (0x80242xxx, 0x800Fxxxx: SetupAPI's codes share that range) sends to the driver page
/// instead. What concerns Windows Update as a whole (network, disk space, policy, a restart) stays.
pub fn for_driver(mut e: ErrInfo) -> ErrInfo {
    let code = u32::from_str_radix(e.code.trim_start_matches("0x"), 16).unwrap_or(0);
    let has = |e: &ErrInfo, step: &str| e.steps.iter().any(|s| s == step);
    let own = code >> 12 == 0x80242 || code >> 16 == 0x800F || has(&e, "dism");
    let packages = has(&e, "catalog");
    e.steps.retain(|s| !["retry", "dism", "sfc", "cleanup", "catalog", "recovery"].contains(&s.as_str()) && !(own && s == "reset"));
    if matches!(e.family.as_str(), "store" | "cache" | "other") && (own || packages && !has(&e, "reset")) {
        e.fix = crate::i18n::t(DRIVER_FIX);
    }
    if code >> 16 == 0x800F {
        let sys = windows::core::HRESULT(code as i32).message().trim().to_string();
        e.name = String::new();
        e.meaning = if sys.is_empty() { tr!("Windows 装这个驱动时出错") } else { tr!("{meaning}（系统说明：{sys}）", meaning = tr!("Windows 装这个驱动时出错"), sys) };
    }
    e
}

/// Windows Update's codes for "the installer failed", whatever the reason was. The same failure had the first
/// as the install's result and the second in the System log (7700X, 2026-12-30).
const INSTALLER_FAILED: [u32; 2] = [0x8007_0643, 0x8024_200B];

/// The same error for Defender's definitions. Windows Update only says that their installer failed, Defender's own log says why (`defender::definition_notes`): `noted` is the code and the description it wrote
/// down, None when it says nothing about this failure, Err when it couldn't be read. Repairing the component store
/// does nothing for the definitions, and the catalog has them as a program that DISM can't install.
pub fn for_definitions(e: ErrInfo, noted: Result<Option<(u32, String)>, String>) -> ErrInfo {
    let given = u32::from_str_radix(e.code.trim_start_matches("0x"), 16).unwrap_or(0);
    let vague = INSTALLER_FAILED.contains(&given);
    let (mut out, code) = match &noted {
        Ok(Some((c, _))) if *c != given && !INSTALLER_FAILED.contains(c) => (explain(*c), *c),
        _ => (e.clone(), given),
    };
    if code != given {
        // Windows has no text for Defender's own codes (0x8050xxxx), Defender's log has
        let said = noted.ok().flatten().map(|n| n.1).unwrap_or_default();
        let reason = match said.trim() {
            sys if !sys.is_empty() && windows::core::HRESULT(code as i32).message().trim().is_empty() => tr!("{meaning}（系统说明：{sys}）", meaning = out.meaning, sys),
            _ => out.meaning,
        };
        out.meaning = tr!("Defender 的病毒库没更新成：{reason}（Defender 自己记下的代码：{code}）", reason, code = out.code);
    } else if vague {
        out.meaning = match noted {
            Ok(_) => tr!("Defender 的病毒库没更新成，Windows 的记录里查不到具体原因"),
            Err(error) => tr!("Defender 的病毒库没更新成。具体原因在 Defender 的日志里，可是这次没读出来：{error}", error),
        };
    }
    (out.code, out.name) = (e.code, e.name);
    out.steps.retain(|s| ["reboot", "network", "time", "services", "policy", "space", "reset", "retry"].contains(&s.as_str()));
    if out.steps.is_empty() {
        out.steps = steps(&["reboot", "retry"]);
    }
    // a wrong signature keeps its own advice, and so does what concerns more than the definitions
    if code != 0x8007_0241 && matches!(out.family.as_str(), "store" | "cache" | "other" | "upgrade" | "na") {
        out.fix = crate::i18n::t(DEFINITIONS_FIX);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_driver_gets_advice_for_drivers() {
        let of = |c: u32| for_driver(explain(c));
        // the installer's own error: neither the cache nor the component store has anything to do with it
        let e = of(0x8024200B);
        assert!(e.steps.is_empty() && e.fix == crate::i18n::t(DRIVER_FIX) && e.meaning == explain(0x8024200B).meaning);
        assert_eq!(of(0x80242FAB).steps, ["reboot"]);
        let e = of(0x800F0247);
        assert!(e.steps.is_empty() && e.fix == crate::i18n::t(DRIVER_FIX) && e.meaning != explain(0x800F0247).meaning);
        // a broken download: the reset stays, with its own sentence
        assert_eq!((of(0x80070002).steps, of(0x80070002).fix), (vec!["reset".to_string()], explain(0x80070002).fix));
        // Windows Update as a whole
        assert_eq!(of(0x80070070).steps, ["space"]);
        assert_eq!(of(0x80072EE2), ErrInfo { steps: vec!["network".into()], ..explain(0x80072EE2) });
        // nothing about packages and component stores is left in any of them
        for e in TABLE {
            let d = of(e.0);
            assert!(!d.steps.iter().any(|s| ["dism", "sfc", "catalog", "recovery", "retry", "cleanup"].contains(&s.as_str())), "{}: {:?}", d.code, d.steps);
            // (0xC19…: feature updates only)
            if !d.code.starts_with("0xC19") && d.family != "na" {
                assert!(!d.fix.contains("官方目录") && !d.fix.contains("组件存储"), "{}: {}", d.code, d.fix); // i18n-ignore
            }
        }
    }
    #[test]
    fn definitions_say_what_defender_noted() {
        let of = |c: u32, noted| for_definitions(explain(c), noted);
        let note = |c: u32, s: &str| Ok(Some((c, s.to_string())));
        // 7700X, 2026-12-30: 0x80070643 in Windows Update, 0x80070241 in Defender's log
        let e = of(0x80070643, note(0x80070241, "WINDOWS TEXT"));
        assert_eq!((e.code.as_str(), e.name.as_str()), ("0x80070643", "ERROR_INSTALL_FAILURE"));
        assert!(e.meaning.contains("0x80070241") && e.meaning.contains(&explain(0x80070241).meaning) && !e.meaning.contains("WINDOWS TEXT"), "{}", e.meaning);
        assert_eq!((e.fix, e.steps), (explain(0x80070241).fix, steps(&["reboot", "reset", "retry"])));
        // Defender's own code: only its log has words for it
        let e = of(0x80070643, note(0x80508007, "DEFENDER TEXT"));
        assert!(e.meaning.contains("DEFENDER TEXT") && e.meaning.contains("0x80508007"), "{}", e.meaning);
        assert_eq!((e.fix, e.steps), (crate::i18n::t(DEFINITIONS_FIX), steps(&["reboot", "retry"])));
        // no connection: that advice stays
        let e = of(0x80070643, note(0x80072EE7, ""));
        assert_eq!((e.family.as_str(), e.fix, e.steps), ("network", explain(0x80072EE7).fix, steps(&["network", "retry"])));
        // nothing better is known: no guess, and an unread log is said
        for c in INSTALLER_FAILED {
            for noted in [Ok(None), note(0x80070643, "")] {
                let e = of(c, noted);
                assert!(e.meaning != explain(c).meaning && !e.meaning.contains("0x") && e.steps.iter().any(|s| s == "retry"), "{e:?}");
            }
            assert!(of(c, Err("SAMPLE REASON".into())).meaning.contains("SAMPLE REASON"));
            assert!(of(c, note(0x80070241, "")).meaning.contains("0x80070241"));
        }
        assert_eq!(of(0x80072EE2, Ok(None)), explain(0x80072EE2));
        // the component store, packages and reinstalling Windows have nothing to do with it
        // (0xC19…: feature updates only)
        for x in TABLE.iter().filter(|x| x.0 >> 20 != 0xC19) {
            for d in [of(x.0, Ok(None)), of(0x80070643, note(x.0, ""))] {
                assert!(!d.steps.is_empty() && !d.steps.iter().any(|s| ["dism", "sfc", "catalog", "recovery", "cleanup", "drivers", "antivirus"].contains(&s.as_str())), "{:X}: {:?}", x.0, d.steps);
                assert!(!d.fix.contains("官方目录") && !d.fix.contains("组件存储"), "{:X}: {}", x.0, d.fix); // i18n-ignore
            }
        }
    }
    #[test]
    fn known_and_unknown() {
        let e = explain(0x800F081F);
        assert_eq!(e.code, "0x800F081F");
        assert_eq!(e.family, "store");
        assert!(e.steps.contains(&"dism".to_string()) && e.steps.contains(&"catalog".to_string()));
        assert_eq!(explain(0x80070070).family, "space");
        assert_eq!(explain(0x800F0999).family, "store");
        assert_eq!(explain(0x8024ABCD).family, "cache");
        assert_eq!(explain(0x8024202A).steps[0], "reboot");
        assert_eq!(explain(0x80242FAB).steps[0], "reboot");
        assert_eq!(explain(0x80243FAB).steps[0], "reset");
        assert_eq!(explain(0x80072EFF).family, "network");
        // every step key is one the window knows
        let known = ["reboot", "retry", "reset", "dism", "sfc", "cleanup", "catalog", "space", "network", "time", "services", "policy", "recovery", "drivers", "antivirus"];
        for e in TABLE {
            for s in e.4 {
                assert!(known.contains(s), "{s}");
            }
        }
    }
}
