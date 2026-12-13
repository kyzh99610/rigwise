# 隐私说明 · Privacy policy

[中文](#中文) · [English](#english)

## 中文

机灵 RigWise 不收集个人信息：没有账号，没有统计和遥测，没有广告，也不会把任何信息发给 RigWise 的开发者。

它只为下面这些功能连接网络。除了“自动检查更新”，其他连接都只在你点了对应的按钮或扫描时才会发生：

| 什么时候 | 连接到哪里 | 对方能看到什么 |
|---|---|---|
| 检查机灵自己的新版本（默认自动，每 6 小时一次；可在 设置 → 关于和更新 关掉） | api.github.com、github.com | 你的 IP 地址和机灵的版本号 |
| 检查和安装软件更新 | winget 官方源（微软），安装包所在的软件官网；api.github.com（查新版本是哪天进入微软官方清单的，会发送软件 ID 和版本号） | 你的 IP 地址，你要更新的软件和版本 |
| 检查和安装驱动、Windows 更新 | Windows Update、微软更新目录（catalog.update.microsoft.com）、NVIDIA（gfwsl.geforce.com 查最新驱动，download.nvidia.com 下载） | 你的 IP 地址；Windows Update 和 NVIDIA 会看到显卡等硬件的型号 ID |
| 安装可选组件（PawnIO、smartmontools） | github.com（PawnIO 官方发布页）、winget 官方源 | 你的 IP 地址 |
| 你点开的网页链接（厂商官网、支持页面） | 在你的浏览器里打开 | 由那个网站决定 |

这些服务各有自己的隐私政策：[GitHub](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement)、[Microsoft](https://privacy.microsoft.com/privacystatement)、[NVIDIA](https://www.nvidia.com/privacy-policy/)。

保存在这台电脑上的数据（设置、日志、注册表备份、安装记录）都在 `%LOCALAPPDATA%\RigWise` 和 `%ProgramData%\RigWise`，不会上传。导出的硬件报告只保存在你的桌面上。卸载机灵后可以直接删除这两个文件夹。

## English

RigWise does not collect personal data: there is no account, no analytics or telemetry, no ads, and nothing is sent to the RigWise developers.

It connects to the network only for the features below. Apart from the automatic update check, every connection happens only when you start a scan or click the matching button:

| When | Where | What the other side sees |
|---|---|---|
| Checking for a new RigWise version (automatic every 6 hours by default; turn it off in Settings → About and updates) | api.github.com, github.com | Your IP address and the RigWise version |
| Checking and installing software updates | The official winget source (Microsoft) and the publisher's download server; api.github.com (the date a version entered Microsoft's winget catalog: sends the package ID and version) | Your IP address and the programs and versions you update |
| Checking and installing drivers and Windows updates | Windows Update, the Microsoft Update Catalog (catalog.update.microsoft.com), NVIDIA (gfwsl.geforce.com for the latest driver, download.nvidia.com) | Your IP address; Windows Update and NVIDIA see hardware IDs such as your graphics card model |
| Installing optional components (PawnIO, smartmontools) | github.com (PawnIO's official releases), the official winget source | Your IP address |
| Links you open (vendor and support pages) | Open in your browser | Up to that website |

These services have their own privacy policies: [GitHub](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement), [Microsoft](https://privacy.microsoft.com/privacystatement), [NVIDIA](https://www.nvidia.com/privacy-policy/).

Data kept on your PC (settings, logs, registry backups, install records) stays in `%LOCALAPPDATA%\RigWise` and `%ProgramData%\RigWise` and is never uploaded. An exported hardware report is saved only to your desktop. After uninstalling RigWise you can delete both folders.
