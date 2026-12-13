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

#[derive(Serialize, Clone, Debug, PartialEq)]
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

struct E(u32, &'static str, &'static str, &'static str, &'static [&'static str], &'static str);

const STORE_FIX: &str = "先用 DISM 修复组件存储，再重试安装；还不行就从微软官方目录下载完整安装包，用 DISM 直接装";

const TABLE: &[E] = &[
    // ---- component store / servicing (CBS)
    E(0x800F081F, "CBS_E_SOURCE_MISSING", "安装这个更新需要的源文件在系统里找不到（组件存储缺文件或损坏）", STORE_FIX, &["dism", "retry", "catalog", "recovery"], "store"),
    E(0x800F0831, "CBS_E_STORE_CORRUPTION", "组件存储损坏：缺少之前某个更新的清单文件", STORE_FIX, &["dism", "retry", "catalog", "recovery"], "store"),
    E(0x80073712, "ERROR_SXS_COMPONENT_STORE_CORRUPT", "组件存储损坏，系统没法再往里装东西", STORE_FIX, &["dism", "sfc", "retry", "catalog", "recovery"], "store"),
    E(0x8007371B, "ERROR_SXS_TRANSACTION_CLOSURE_INCOMPLETE", "更新需要的系统组件不完整", STORE_FIX, &["dism", "retry", "catalog"], "store"),
    E(0x80073701, "ERROR_SXS_ASSEMBLY_MISSING", "缺少更新依赖的系统组件", STORE_FIX, &["dism", "retry", "catalog"], "store"),
    E(0x80070490, "ERROR_NOT_FOUND", "系统组件或更新记录缺失/损坏", STORE_FIX, &["dism", "sfc", "retry", "catalog"], "store"),
    E(0x800F0988, "", "增量更新文件对不上，常见于组件存储里旧版本文件太多", "先清理组件存储（不会删你的文件），再修复、重试", &["cleanup", "dism", "retry", "catalog"], "store"),
    E(0x800F0900, "CBS_E_XML_PARSER_FAILURE", "更新包里的清单读不出来（下载的文件可能坏了）", "重置更新组件让它重新下载；还不行就从微软官方目录直接装", &["reset", "retry", "catalog"], "cache"),
    E(0x800F0922, "CBS_E_INSTALLERS_FAILED", "更新里的安装步骤失败。常见原因：系统保留/EFI 分区空间不够、VPN 或代理挡住了连接、可选功能（如 .NET 3.5）装不上", "断开 VPN/代理后重启再试；不行再修复组件存储或从官方目录直接装", &["reboot", "network", "dism", "catalog"], "store"),
    E(0x800F0823, "CBS_E_NEW_SERVICING_STACK_REQUIRED", "需要先装新版的服务堆栈更新（SSU）", "先装其他可用更新（特别是服务堆栈更新），再装这个；或从官方目录下载（新版累积更新已自带 SSU）", &["retry", "catalog"], "store"),
    E(0x800F081E, "CBS_E_NOT_APPLICABLE", "这个更新不适用于这台电脑（版本/架构不对，或已经装了更新的版本）", "一般可以忽略", &[], "na"),
    E(0x80092004, "CRYPT_E_NOT_FOUND", "找不到更新的加密签名信息，通常是缺少前置的服务堆栈更新", "先装其他可用更新，再从官方目录直接装这个", &["retry", "catalog"], "store"),
    // ---- download cache / agent
    E(0x80070002, "ERROR_FILE_NOT_FOUND", "找不到更新需要的文件（下载缓存不完整）", "重置更新组件（清空下载缓存）后重试", &["reset", "retry", "catalog"], "cache"),
    E(0x80070003, "ERROR_PATH_NOT_FOUND", "找不到更新需要的文件夹（下载缓存不完整）", "重置更新组件后重试", &["reset", "retry", "catalog"], "cache"),
    E(0x8007000D, "ERROR_INVALID_DATA", "更新数据无效（下载缓存损坏）", "重置更新组件后重试", &["reset", "retry", "catalog"], "cache"),
    E(0x80070057, "E_INVALIDARG", "参数错误，通常是更新缓存或设置异常", "重置更新组件后重试", &["reset", "retry"], "cache"),
    E(0x80246007, "WU_E_DM_NOTDOWNLOADED", "更新没有下载完", "重置更新组件后重新下载", &["reset", "retry"], "cache"),
    E(0x80246008, "WU_E_DM_FAILTOCONNECTTOBITS", "连不上后台智能传输服务（BITS）", "恢复被禁用的服务并重置更新组件", &["services", "reset", "retry"], "cache"),
    E(0x80240034, "WU_E_DOWNLOAD_FAILED", "下载失败", "检查网络；再重置更新组件后重试", &["network", "reset", "retry"], "cache"),
    E(0x80240022, "WU_E_ALL_UPDATES_FAILED", "这一批更新全部失败了", "重置更新组件、修复组件存储后逐个重试", &["reset", "dism", "retry"], "cache"),
    E(0x80240FFF, "WU_E_UNEXPECTED", "Windows 更新内部出错", "重置更新组件后重试", &["reset", "retry"], "cache"),
    E(0x8024200B, "WU_E_UH_INSTALLERFAILURE", "更新自带的安装程序报错", "重置更新组件、修复组件存储；还不行从官方目录直接装", &["reset", "dism", "retry", "catalog"], "cache"),
    E(0x8024200D, "WU_E_UH_NEEDANOTHERDOWNLOAD", "还需要再下载一部分（要先装前置更新）", "先装其他可用更新再重试", &["retry"], "cache"),
    E(0x80242016, "WU_E_UH_POSTREBOOTUNEXPECTEDSTATE", "重启后更新的状态不对", "修复组件存储后重试", &["dism", "retry", "catalog"], "store"),
    E(0x80242014, "WU_E_UH_POSTREBOOTSTILLPENDING", "更新已经装了一半，要重启电脑才能完成", "重启电脑（重启时会显示“正在处理更新”，别关机）", &["reboot"], "reboot"),
    E(0x80248007, "WU_E_DS_NODATA", "更新数据库里缺数据", "重置更新组件后重试", &["reset", "retry"], "cache"),
    E(0x8024000B, "WU_E_CALL_CANCELLED", "操作被取消了", "直接重试", &["retry"], "other"),
    E(0x800704C7, "ERROR_CANCELLED", "操作被取消了", "直接重试", &["retry"], "other"),
    E(0x8024001E, "WU_E_SERVICE_STOP", "更新服务被停止，或系统正在关机", "稍后重试", &["retry"], "other"),
    E(0x80240016, "WU_E_INSTALL_NOT_ALLOWED", "别的安装正在进行，暂时不能装", "等它完成或重启后重试", &["reboot", "retry"], "reboot"),
    E(0x80240017, "WU_E_NOT_APPLICABLE", "这个更新不适用于这台电脑", "一般可以忽略", &[], "na"),
    E(0x80240020, "WU_E_NO_INTERACTIVE_USER", "需要有人登录着电脑才能装", "保持登录状态重试", &["retry"], "other"),
    // ---- permissions, files in use, resources
    E(0x80070005, "E_ACCESSDENIED", "权限不够，或被安全软件拦住了", "用管理员身份运行；暂时关掉第三方杀毒软件后重试", &["antivirus", "reset", "retry"], "other"),
    E(0x80070020, "ERROR_SHARING_VIOLATION", "文件被别的程序占用（常见是杀毒软件或备份软件）", "重启后重试，必要时暂时关掉杀毒软件", &["reboot", "antivirus", "retry"], "other"),
    E(0x8007000E, "E_OUTOFMEMORY", "内存不够", "关掉大程序或重启后重试", &["reboot", "retry"], "other"),
    E(0x80070070, "ERROR_DISK_FULL", "C 盘空间不够", "清理 C 盘（建议留 20 GB 以上）后重试", &["space", "retry"], "space"),
    E(0x80070422, "ERROR_SERVICE_DISABLED", "Windows 更新需要的服务被禁用了（常见于用过“禁止更新”工具）", "恢复这些服务的默认启动方式", &["services", "retry"], "policy"),
    E(0x8007001F, "ERROR_GEN_FAILURE", "设备没有响应（装驱动时常见）", "重启后重试", &["reboot", "retry"], "other"),
    E(0x800705B4, "ERROR_TIMEOUT", "操作超时", "检查网络，重置更新组件后重试", &["network", "reset", "retry"], "network"),
    E(0x80070643, "ERROR_INSTALL_FAILURE", "安装过程中出现致命错误。常见于 .NET、Defender 定义更新，或恢复分区（WinRE）空间不够", "重启后重试；不行从官方目录直接装", &["reboot", "retry", "catalog"], "other"),
    E(0x80070652, "ERROR_INSTALL_ALREADY_RUNNING", "另一个安装程序正在运行", "等它完成或重启后重试", &["reboot", "retry"], "reboot"),
    E(0x80070BC2, "ERROR_SUCCESS_REBOOT_REQUIRED", "需要重启才能完成", "重启电脑", &["reboot"], "reboot"),
    E(0x80070BC9, "ERROR_FAIL_REBOOT_REQUIRED", "之前的更新还等着重启，重启前装不了新的", "先重启，再重试", &["reboot", "retry"], "reboot"),
    E(0x8007045B, "ERROR_SHUTDOWN_IN_PROGRESS", "系统正在关机或重启", "重启完成后重试", &["reboot", "retry"], "reboot"),
    E(0x80070103, "ERROR_NO_MORE_ITEMS", "驱动已经装过，或已有更合适的版本", "通常可以忽略", &[], "na"),
    // ---- network
    E(0x80072EE2, "ERROR_INTERNET_TIMEOUT", "连接微软服务器超时", "检查网络或代理后重试", &["network", "retry"], "network"),
    E(0x80072EE7, "ERROR_INTERNET_NAME_NOT_RESOLVED", "解析不了微软服务器地址（DNS 有问题）", "检查网络/DNS 设置", &["network", "retry"], "network"),
    E(0x80072EFD, "ERROR_INTERNET_CANNOT_CONNECT", "连不上微软服务器", "检查网络、代理和防火墙", &["network", "retry"], "network"),
    E(0x80072EFE, "ERROR_INTERNET_CONNECTION_ABORTED", "连接中途断了", "网络稳定后重试", &["network", "retry"], "network"),
    E(0x80072F8F, "ERROR_INTERNET_SECURE_FAILURE", "安全连接失败，最常见原因是电脑时间不对", "校准电脑时间后重试", &["time", "network", "retry"], "network"),
    E(0x800B0109, "CERT_E_UNTRUSTEDROOT", "证书不受信任（根证书没更新或电脑时间不对）", "校准时间后重试", &["time", "retry"], "network"),
    E(0x8024402C, "WU_E_PT_WINHTTP_NAME_NOT_RESOLVED", "代理或 DNS 设置有问题，找不到更新服务器", "检查代理设置（包括系统 WinHTTP 代理）", &["network", "retry"], "network"),
    E(0x8024401C, "WU_E_PT_HTTP_STATUS_REQUEST_TIMEOUT", "请求更新服务器超时", "网络稳定后重试", &["network", "retry"], "network"),
    E(0x80244018, "WU_E_PT_HTTP_STATUS_FORBIDDEN", "被代理或防火墙拒绝（403）", "检查代理和防火墙", &["network"], "network"),
    E(0x80244019, "WU_E_PT_HTTP_STATUS_NOT_FOUND", "服务器上找不到这个文件（404）", "重置更新组件后重试", &["reset", "retry"], "cache"),
    E(0x80244022, "WU_E_PT_HTTP_STATUS_SERVICE_UNAVAIL", "微软服务器暂时不可用（503）", "过一会儿再试", &["retry"], "network"),
    E(0x8024402F, "WU_E_PT_ECP_SUCCEEDED_WITH_ERRORS", "处理更新目录文件时出错（常被网络过滤或安全软件干扰）", "检查网络和安全软件，重置更新组件后重试", &["network", "reset", "retry"], "network"),
    // ---- policy
    E(0x8024500C, "WU_E_REDIRECTOR_CONNECT_POLICY", "连接 Windows 更新被系统策略阻止", "检查 Windows 更新策略（公司电脑请找管理员）", &["policy"], "policy"),
    E(0x80240438, "WU_E_PT_ENDPOINT_UNREACHABLE", "更新服务器连不上（网络或策略阻止）", "检查网络和 Windows 更新策略", &["network", "policy"], "policy"),
    E(0x8024002E, "WU_E_WU_DISABLED", "Windows 更新被策略禁用", "检查 Windows 更新策略", &["policy"], "policy"),
    // ---- feature updates / upgrades
    E(0xC1900101, "", "功能更新因为驱动问题被自动退回（常见：显卡、网卡、杀毒软件的驱动）", "先更新显卡/网卡驱动，卸载第三方杀毒软件，拔掉不必要的外设后再试", &["drivers", "antivirus", "space"], "upgrade"),
    E(0xC1900208, "", "有不兼容的软件挡住了升级", "卸载提示的不兼容软件（常见是旧版杀毒/虚拟化软件）", &["antivirus"], "upgrade"),
    E(0xC1900200, "", "这台电脑不满足升级的最低硬件要求", "无法通过 Windows 更新升级", &[], "na"),
    E(0xC1900202, "", "这台电脑不满足升级的最低硬件要求", "无法通过 Windows 更新升级", &[], "na"),
    E(0xC1900107, "", "上一次升级的清理还没完成", "重启电脑，并清理组件存储后再试", &["reboot", "cleanup"], "reboot"),
    E(0xC190020E, "", "磁盘空间不够升级", "清理 C 盘空间（建议 30 GB 以上）", &["space"], "space"),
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
            meaning: e.2.into(),
            fix: e.3.into(),
            steps: steps(e.4),
            family: e.5.into(),
        };
    }
    let sys = windows::core::HRESULT(code as i32).message().trim().to_string();
    let sys_note = if sys.is_empty() { String::new() } else { format!("（系统说明：{sys}）") };
    let (meaning, fix, st, family): (&str, &str, &[&str], &str) = match code >> 16 {
        _ if code >> 8 == 0x80072E || code >> 8 == 0x80072F => ("网络连接出错", "检查网络、代理和电脑时间后重试", &["network", "time", "retry"], "network"),
        0x800F => ("系统组件安装（CBS）出错，多半是组件存储有问题", STORE_FIX, &["dism", "retry", "catalog", "recovery"], "store"),
        0x8024 => ("Windows 更新程序本身出错", "重置更新组件后重试", &["reset", "retry", "catalog"], "cache"),
        0x8007 if (code & 0xFFFF) >= 0x36B0 && (code & 0xFFFF) <= 0x3800 => ("系统组件（SxS）出错", STORE_FIX, &["dism", "sfc", "retry", "catalog"], "store"),
        0x8007 => ("Windows 系统错误", "重启后重试；不行再重置更新组件、修复组件存储", &["reboot", "reset", "dism", "retry"], "other"),
        0xC190 => ("功能更新/升级失败", "更新驱动、卸载第三方杀毒软件、清理空间后再试", &["drivers", "antivirus", "space"], "upgrade"),
        _ => ("未收录的错误代码", "按推荐顺序修复：重置更新组件 → 修复组件存储 → 重试 → 官方目录直接装", &["reset", "dism", "retry", "catalog"], "other"),
    };
    ErrInfo {
        code: hex,
        name: String::new(),
        meaning: format!("{meaning}{sys_note}"),
        fix: fix.into(),
        steps: steps(st),
        family: family.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_and_unknown() {
        let e = explain(0x800F081F);
        assert_eq!(e.code, "0x800F081F");
        assert_eq!(e.family, "store");
        assert!(e.steps.contains(&"dism".to_string()) && e.steps.contains(&"catalog".to_string()));
        assert_eq!(explain(0x80070070).family, "space");
        assert_eq!(explain(0x800F0999).family, "store");
        assert_eq!(explain(0x8024ABCD).family, "cache");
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
