# Privacy policy · 隐私说明

[English](#english) · [中文](#中文)

## English

RigWise does not collect personal data: there is no account, no analytics or telemetry, no ads, and nothing is sent to the RigWise developers.

It connects to the network only for the features below. When it goes online by itself:

- every time RigWise opens, it runs one full scan (software, drivers, Windows Update, BIOS and so on: the "checking" rows of the table);
- when the window has stayed open for more than 6 hours (minimized to the tray, for example), it scans again when you come back to it;
- when the Microsoft Update Catalog refuses lookups, it tries again after 4, 8 and 16 minutes;
- a minute after RigWise opens and then every 6 hours, it checks for a new version of itself and downloads it in the background (on by default; you can turn it off).

These scans only read information; they never download or install an update and never start a virus scan. Downloads, installs and virus scans start only after you click the matching button. RigWise's own new version is the one exception: it is downloaded in the background, and Microsoft Defender scans that file. It is installed only when you select **Restart and update**.

| When | Where | What the other side sees |
|---|---|---|
| Checking for a new RigWise version and downloading it (automatic by default; turn it off in Settings → About and updates) | api.github.com, github.com, and GitHub's download servers (githubusercontent.com) | Your IP address and the RigWise version |
| Checking and installing software updates (also the apps on the driver page's peripheral cards and the drive makers' tools on the disk page) | The official winget source and the Microsoft Store (both Microsoft) and the publisher's download server; api.github.com (the date a version entered Microsoft's winget catalog: sends the package ID and version); when a download doesn't match the catalog's checksum, also raw.githubusercontent.com (that version's catalog manifest) and the publisher's server (the installer's first byte, for its last-modified date and whether a web page comes back instead; the file itself isn't downloaded) | Your IP address and the programs and versions you update |
| Checking and installing drivers and Windows updates | Windows Update; the Microsoft Update Catalog (catalog.update.microsoft.com, searched by your devices' hardware IDs; its files come from Microsoft's download servers under windowsupdate.com and microsoft.com); NVIDIA (gfwsl.geforce.com for the latest driver, download.nvidia.com) | Your IP address; Microsoft and NVIDIA see hardware IDs such as your graphics card model |
| Checking and installing Intel drivers and software (on PCs with Intel hardware) | dsadata.intel.com (the driver catalog Intel Driver & Support Assistant itself uses, downloaded whole, no hardware details sent), downloadmirror.intel.com (the drivers you choose to install) | Your IP address; Intel sees which driver package you download |
| Checking and installing AMD chipset and graphics drivers (AMD motherboards, AMD graphics cards or integrated graphics) | Your chipset's driver page and your graphics card's (for integrated graphics, your processor's) driver page on www.amd.com, drivers.amd.com (the driver you choose to install) | Your IP address and your motherboard's chipset, graphics card or processor model |
| Checking for a newer BIOS (ASUS motherboards and laptops, Colorful motherboards) | ASUS: the support-site interface on www.asus.com. Colorful: the lists behind the download page on www.colorfulgroup.com | Your IP address and the motherboard or laptop model |
| Checking the connection and this PC's clock (Windows Update page, also part of the automatic scan) | www.microsoft.com, five short requests; if they all fail, one more without encryption, in case a wrong clock is the reason | Your IP address |
| Scanning for viruses with Microsoft Defender (Maintenance → Security check) | Microsoft: Defender gets the latest virus definitions before the scan. Whether it also asks Microsoft's cloud about files or sends samples depends on your settings in Windows Security, not on RigWise | Your IP address, and whatever Defender sends under those settings |
| Installing optional components (PawnIO, smartmontools) | PawnIO: api.github.com and github.com (its official releases) and GitHub's download servers (githubusercontent.com). smartmontools: the official winget source and the publisher's download server | Your IP address |
| Links you open (vendor and support pages) | Open in your browser | Up to that website |

Downloaded installers are scanned with Windows' own Microsoft Defender before they run; whether Defender checks with Microsoft's cloud depends on your settings in Windows Security, not on RigWise.

These services have their own privacy policies: [GitHub](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement), [Microsoft](https://privacy.microsoft.com/privacystatement), [NVIDIA](https://www.nvidia.com/privacy-policy/), [Intel](https://www.intel.com/content/www/us/en/privacy/intel-privacy-notice.html), [AMD](https://www.amd.com/en/legal/privacy.html), [ASUS](https://www.asus.com/terms_of_use_notice_privacy_policy/privacy_policy/).

Data recovery, drive images, wiping a drive and the rescue mode work offline. The log says how many files were found, not what they are called.

Data kept on your PC (settings, logs, registry backups, install records, the result of the last virus scan) stays in `%LOCALAPPDATA%\RigWise` and `%ProgramData%\RigWise` and is never uploaded. A system report exported from the Hardware info page is saved only to your desktop; it includes the computer name. After uninstalling RigWise you can delete both folders. RigWise on a USB stick keeps its settings, logs and reports on the stick, in a folder with the PC's name; on the PC it leaves only the backups that undo a change, in `%ProgramData%\RigWise`. A report saved in the rescue mode is on the stick too and includes the name of the PC it was made on.

**Feedback and support** (Settings): RigWise builds a diagnostic report on this PC and shows you all of it first. It leaves out the computer name, the Windows user name, the user folder path, memory module serial numbers, MAC addresses and account SIDs. "Copy and open GitHub" only copies the report to the clipboard and opens GitHub's issue form in your browser; whether you paste and submit it is up to you, and once submitted it is public on GitHub. RigWise never uploads the report itself.

## 中文

机灵 RigWise 不收集个人信息：没有账号，没有统计和遥测，没有广告，也不会把任何信息发给 RigWise 的开发者。

它只为下面这些功能连接网络。什么时候会自己连网：

- 每次打开机灵，它会自动做一次完整扫描（软件、驱动、Windows 更新、BIOS 等，也就是下表里“检查”的那几行）；
- 窗口一直开着超过 6 小时（比如最小化到托盘），你再回到窗口时会自动重新扫描一次；
- 微软更新目录拒绝查询时，会在 4、8、16 分钟后自动再查；
- 打开机灵一分钟后，以及之后每 6 小时，检查机灵自己的新版本，有的话在后台下载好（默认开着，可以关掉）。

这些扫描只读取信息，不会下载或安装任何更新，也不会自己开始查病毒。下载、安装和查病毒要等你点了对应的按钮才会开始。只有机灵自己的新版本例外：它会在后台下载，下载好的文件由 Microsoft Defender 扫描一遍；要等你点“重启并更新”才会安装。

| 什么时候 | 连接到哪里 | 对方能看到什么 |
|---|---|---|
| 检查并下载机灵自己的新版本（默认自动；可在 设置 → 关于和更新 关掉） | api.github.com、github.com，以及 GitHub 的下载服务器（githubusercontent.com） | 你的 IP 地址和机灵的版本号 |
| 检查和安装软件更新（也包括驱动页外设卡片上的配套软件和硬盘页上的硬盘厂商工具） | winget 官方源和微软商店（都是微软的），安装包所在的软件官网；api.github.com（查新版本是哪天进入微软官方清单的，会发送软件 ID 和版本号）；下载的文件和官方记录的校验值对不上时，还会从 raw.githubusercontent.com 读这个版本的官方清单，并向软件官网要安装包的第一个字节，看它最后修改的日期、给的是不是网页（不下载整个文件） | 你的 IP 地址，你要更新的软件和版本 |
| 检查和安装驱动、Windows 更新 | Windows Update；微软更新目录（catalog.update.microsoft.com，用设备的硬件 ID 搜索；文件从微软在 windowsupdate.com 和 microsoft.com 下的下载服务器下载）；NVIDIA（gfwsl.geforce.com 查最新驱动，download.nvidia.com 下载） | 你的 IP 地址；微软和 NVIDIA 会看到显卡等硬件的型号 ID |
| 检查和安装 Intel 驱动和软件（电脑里有 Intel 硬件时） | dsadata.intel.com（Intel 驱动助手 DSA 自己用的驱动目录，整份下载，不发送硬件信息）、downloadmirror.intel.com（下载你点了安装的驱动） | 你的 IP 地址；下载时 Intel 会知道是哪个驱动包 |
| 检查和安装 AMD 芯片组和显卡驱动（AMD 主板、AMD 显卡或核显） | www.amd.com 上你主板芯片组的驱动页面和你的显卡（核显按处理器）的驱动页面、drivers.amd.com（下载你点了安装的驱动） | 你的 IP 地址，你的主板芯片组、显卡或处理器型号 |
| 检查 BIOS 有没有新版本（华硕主板和笔记本、七彩虹主板） | 华硕：www.asus.com 的支持网站接口；七彩虹：www.colorfulgroup.com 下载页用的列表 | 你的 IP 地址，主板或笔记本的型号 |
| 检查网络和电脑时间（Windows 更新页，自动扫描时也会做） | www.microsoft.com，五次很小的请求；全都失败时再不加密地试一次，因为电脑时间不对也会让加密连接失败 | 你的 IP 地址 |
| 用 Microsoft Defender 查病毒（维护 → 安全体检） | 微软：Defender 在扫描前更新病毒库。它会不会向微软的云端查询文件、发送样本，取决于你在“Windows 安全中心”里的设置，和机灵无关 | 你的 IP 地址，以及 Defender 按那些设置自己发送的内容 |
| 安装可选组件（PawnIO、smartmontools） | PawnIO：api.github.com、github.com（它的官方发布页）和 GitHub 的下载服务器（githubusercontent.com）；smartmontools：winget 官方源和它的发行商的下载服务器 | 你的 IP 地址 |
| 你点开的网页链接（厂商官网、支持页面） | 在你的浏览器里打开 | 由那个网站决定 |

下载的安装包在运行前会交给 Windows 自带的 Microsoft Defender 扫描；Defender 会不会向微软的云端查询，取决于你在“Windows 安全中心”里的设置，和机灵无关。

这些服务各有自己的隐私政策：[GitHub](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement)、[Microsoft](https://privacy.microsoft.com/privacystatement)、[NVIDIA](https://www.nvidia.com/privacy-policy/)、[Intel](https://www.intel.com/content/www/us/en/privacy/intel-privacy-notice.html)、[AMD](https://www.amd.com/en/legal/privacy.html)、[ASUS](https://www.asus.com/terms_of_use_notice_privacy_policy/privacy_policy/)。

数据恢复、硬盘镜像、清空硬盘和救援模式都不连网。日志只记找到了多少个文件，不记文件名。

保存在这台电脑上的数据（设置、日志、注册表备份、安装记录、上次查病毒的结果）都在 `%LOCALAPPDATA%\RigWise` 和 `%ProgramData%\RigWise`，不会上传。从“硬件信息”页导出的配置报告只保存在你的桌面上，里面有电脑名。卸载机灵后可以直接删除这两个文件夹。U 盘版的设置、日志和报告都存在 U 盘上，文件夹名里有那台电脑的电脑名；那台电脑上只在 `%ProgramData%\RigWise` 留下撤销改动要用的备份。救援模式存的报告也在 U 盘上，里面有那台电脑的电脑名。

**反馈和支持**（设置页）：机灵会在这台电脑上生成一份诊断报告，先给你看全部内容。报告里去掉了电脑名、Windows 用户名、用户文件夹路径、内存条序列号、网卡地址和账户 SID。你点“复制并打开 GitHub”后，报告只是复制到剪贴板，再在浏览器里打开 GitHub 的反馈表单；要不要粘贴、提交，由你决定。提交后它就是 GitHub 上的公开内容。机灵自己不会上传报告。
