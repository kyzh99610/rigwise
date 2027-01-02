<div align="center">

<img src="app/src-tauri/icons/128x128@2x.png" width="88" height="88" alt="机灵的图标">

# 机灵 RigWise

**开源、免费的 Windows 电脑保养与硬件工具箱：更新、清理、修复，也能看清硬件真实的工作状态。**

[![Latest release](https://img.shields.io/github/v/release/kyzh99610/rigwise?label=release&color=2f6bff)](https://github.com/kyzh99610/rigwise/releases/latest) [![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-2f6bff)](LICENSE) [![Checks on main](https://img.shields.io/github/actions/workflow/status/kyzh99610/rigwise/check.yml?branch=main&label=checks)](https://github.com/kyzh99610/rigwise/actions/workflows/check.yml) ![Windows 10 and 11, 64-bit](https://img.shields.io/badge/Windows-10%20%7C%2011%20x64-2f6bff) ![Interface in 10 languages](https://img.shields.io/badge/languages-10-2f6bff)

[English](README.md) · 简体中文

### [下载 Windows 版](https://github.com/kyzh99610/rigwise/releases/latest)

安装包 7.5 MB · 没有广告 · 不用注册 · 不收集信息 · 没有付费版

**在 [14 台真实电脑](#实测过的电脑) 上测过**：从 i7-11800H 笔记本到 9950X 台式机，每一台都把传感器读数和 HWiNFO 对照过

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/overview-dark-zh-CN.png">
  <img src="docs/screenshots/overview-light-zh-CN.png" width="860" alt="扫描后的总览页：2 个软件有新版、驱动和 Windows 都是最新、硬件没有发现问题、1 块硬盘健康、684.9 MB 垃圾">
</picture>

</div>

很多同类工具的好功能都放在付费版里，或者分散在五六个不同的软件里。RigWise 把常用的部分重新独立实现了一遍，用 GPL-3.0 开源，任何人都可以免费使用、检查和改进。

## 功能

| 模块 | 能做什么 |
|---|---|
| 一起处理 | 一个对话框列出已勾选的软件更新、驱动、Windows 更新、垃圾和失效的注册表条目，确认一次就按顺序做完 |
| 查找 | 按 Ctrl+K，直接跳到任何页面、设置、已装软件、开机启动项或设备 |
| U 盘版 | 在设置里把机灵放到 U 盘上，到别的电脑上不用安装就能检查。设置、日志和报告都存在 U 盘上，每台电脑一个文件夹；那台电脑上只留下撤销改动要用的备份。电脑进不了 Windows 时，在恢复环境的命令提示符里打开它：检查硬盘，说出最近几次死机是什么、最后装了什么，还能把文件复制到别的盘（这个救援模式在一台 Windows 11 电脑的恢复环境里用过，还没在真的进不了系统的电脑上试过） |
| 软件更新 | 通过 winget 检查已装软件的官方新版本，勾选后一键静默更新；显示下载进度，可以边装边下、随时停止；安装包要过五关检查（见“安全原则”）；winget 管不到的软件会标出它靠什么更新（游戏平台、驱动页、软件自己）；新版换了安装包种类的软件可以卸旧装新；更新 Microsoft 365 时不会装回你去掉的 Office 程序 |
| 驱动更新 | 通过 Windows Update 和微软更新目录，按设备的硬件 ID 查找经过微软认证的驱动；Intel、AMD（芯片组和显卡）、NVIDIA 的驱动直接和厂商官网的最新版比较，点一下就能下载安装（核对厂商签名，装前建还原点）；下载断了会接着下，哪个驱动下得太久可以跳过；Windows 报错的设备可以只重启那一个试试，有时就好了；海盗船、罗技、NZXT 等外设的配套软件可以直接更新或安装；BIOS 有新版本或缺少厂商公布的安全修复时提醒，华硕和七彩虹的主板会列出官网最新的版本，华擎和微星的主板可以直接打开那块板自己的页面（机灵自己不会刷 BIOS；Windows 更新有时会提供 BIOS / 固件更新，这类更新默认不勾选，你勾上安装的话会在重启时刷写）；华硕电脑上显示 Armoury Crate 的服务、组件版本和更新失败的原因，能修好“版本登记丢了、更新一直失败”这种故障；列出网卡、声卡、蓝牙、芯片组等设备的驱动年龄 |
| 安全体检 | 看看有没有杀毒软件在保护这台电脑；用 Windows 自带的 Microsoft Defender 查病毒（快速、全盘或离线扫描），查到病毒由 Defender 自动处理，第一次扫描前会先说明；机灵没有自己的杀毒引擎，也不改 Defender 的设置 |
| 系统精简 | 列出 Windows 自带的应用（OneDrive、Copilot、新闻、纸牌等），勾选后确认一次就全部移除；你打开过的不会自动勾选，桌面或文档还在 OneDrive 里时不能移除它；只影响当前账户，不改 Windows 设置 |
| 卸载软件 | 运行软件自己的卸载程序，卸完确认已经移除；之后列出它留下的文件夹、快捷方式、计划任务、服务、驱动和注册表项（“卸载残留”，记录 90 天），默认只勾确实属于它的；文件夹移到回收站，注册表项和计划任务先备份，可以在注册表页还原；商店应用和大部分 Windows 自带的应用也能在这里卸载，只影响当前账户；台式机拆下 NVIDIA、AMD 或 Intel 显卡以后，可以清掉它留下的软件、驱动包和设备记录，NVIDIA 的还包括文件夹、设置、计划任务和服务；换了主板、没有重装 Windows 的话，可以清掉旧主板自带设备留下的驱动包和设备记录 |
| Windows 更新 | 安装系统更新；更新失败时解释错误代码，并按“从轻到重”给出修复步骤（重置组件、DISM 修复、从微软更新目录下载安装）；系统随后其实已经装好的失败记录会自动去掉 |
| 系统修复 | DISM 和 SFC，带实时进度和结果说明；死机或断电后，找出当时正在写、现在只剩零字节的坏文件，告诉你该重装哪个软件（管理员模式） |
| 硬盘健康 | 读取 SMART / NVMe 健康数据（不装额外软件也能读 NVMe），给出寿命和风险提示；十铨 GE PRO、GC PRO、GA PRO、G70 PRO 会告诉你下一步该用哪个固件工具，并给出官网链接（机灵不下载也不运行这个工具） |
| 数据恢复 | 只读取出问题的盘，找到的文件存到另一个盘。误删：列出还找得到的文件，标明哪些可能已经损坏；固态硬盘通常不到一分钟就会自己清掉删除的内容，能找回的很少。格式化过，或 Windows 说“需要格式化”：通过引导区的备份把文件读出来，深度查找还能按原来的名字或内容找更早的文件。分区不见了：找出分区表里已经没有的分区。盘快坏了：先把好读的地方读出来做成镜像，再在镜像里找，可以随时停、下次接着做，也能交给 GNU ddrescue 接着读。硬盘有响声、摔过或进过水，请直接送专业的数据恢复公司 |
| 搬到新硬盘 | 看看 C 盘的内容新硬盘放不放得下，再给出这块新硬盘厂家自己的免费克隆工具的官网链接（三星、西部数据、英睿达、金士顿、海盗船、雷克沙、SK 海力士）。机灵自己不克隆硬盘 |
| 清空整块硬盘 | 把不再用的硬盘、U 盘或存储卡整块清空，隐藏的分区也一起清掉；动手前先列出上面有什么，等你确认。装着 Windows 的那块永远不会出现在可选的里面 |
| 垃圾清理 | 临时文件、更新缓存、旧安装包、显卡驱动残留；浏览器网页缓存可选（默认不勾，不碰登录状态、记录、书签和密码），雷蛇旧日志可选（默认不勾）；被占用的文件自动跳过 |
| 注册表 | 只清理指向已不存在文件的条目，每一项删除前都导出 `.reg` 备份，可以一键还原 |
| 磁盘空间 | 看清硬盘空间被什么占了：按文件夹逐层查看、最大的文件，并用大白话说明 WinSxS、休眠文件、Windows.old、微信文件、游戏库、WSL 虚拟磁盘等是什么、能不能删、该去哪里清理（只读取，不删除任何东西） |
| 开机启动 | 列出开机自动运行的程序、微软商店的应用、计划任务和第三方服务，写明它也叫什么、是谁发布的，机灵知道用途的还会说明是干什么的；可以关掉不需要的（随时能改回来）；机灵正忙着别的事时也能先拨好开关，做完后再应用；会提示哪些是给这台电脑上没有的硬件用的，比如没有三星硬盘时的 Samsung Magician |
| 论坛求助报告 | 发帖求助时一键生成一页可以直接粘贴的文字：配置、最近 30 天的死机和硬件错误（WHEA）、硬盘健康、现在的温度和功耗；电脑名、用户名和序列号都已去掉 |
| 硬件信息 | CPU（实测每个核心的真实频率）、缓存、内存条、主板、显卡（包括显存颗粒的类型和厂家，NVIDIA 显卡还有体质分 ASIC Quality）；检查 BIOS 设置和常见问题；核对厂商公开确认过的硬件和固件问题（比如 13、14 代酷睿的 Vmin 问题、出过问题的 SSD 固件）；可选给出超频 / 降压建议（只给建议，不改任何设置） |
| 实时监控 | 每个逻辑处理器的占用、内核态 / 用户态 / 中断 / DPC、休眠状态；进程列表（普通权限也能看全）；内存构成；显卡（NVIDIA、AMD 和 Intel Arc 显卡、AMD 核显可看温度、频率和功耗，独立显卡还有风扇）；硬盘和网络；最高 / 最低 / 平均值；能测到的部件（处理器、显卡、部分 DDR5 内存）的功率合计和用电量；可无限时长记录到 CSV；可选把读数通过共享内存提供给桌面小部件和脚本（[格式说明](docs/shared-memory.md)）；鼠标停在托盘图标上，会弹出小面板显示主要读数 |
| 跑分 | 硬盘顺序 / 随机读写（多种队列深度）、内存带宽和延迟、CPU 单核 / 多核 |
| 稳定性测试 | CPU 满载并逐题校验计算结果（能抓出超频或降压后算错的核心）、Windows 内的内存检测、Windows 内存诊断入口 |

### 可选：底层传感器（PawnIO）

CPU 温度和功耗、功耗墙、内存 SPD 参数和实时时序、主板风扇转速，这些数据 Windows 不让普通程序读取，需要一个内核驱动。RigWise 用的是开源、有正式签名的 [PawnIO](https://pawnio.eu/) 驱动（不会被 Windows Defender 拦截），**只在你在设置里点确认后**才会从官方 GitHub 下载，并核对 SHA-256 和数字签名。目前只读取，风扇、电压、频率这些设置一样都不改。唯一的例外：华硕等主板的固件会锁住风扇传感器的读取接口，RigWise 会像 Linux 和 HWiNFO 一样把这把锁解开（只是让读数能读出来，重启后固件会再锁上）。

## 实测过的电脑

机灵在下面 14 台电脑上开发和测试，每一台都把传感器读数和 HWiNFO 对照过。内存写的是“容量、品牌、型号 @速度（MT/s） CL”，是它在那台电脑上跑过的最好设置，常常和内存条标称的不同。

<table>
<tr><th><sub>CPU</sub></th><th><sub>主板或笔记本</sub></th><th><sub>显卡</sub></th><th><sub>内存</sub></th><th><sub>固态硬盘</sub></th></tr>
<tr><td nowrap><sub>i9-13900KS</sub></td><td><sub>华硕 ROG STRIX Z690-A GAMING WIFI D4</sub></td><td><sub>RTX 5070</sub></td><td nowrap><sub>4×8GB 十铨 UD4-3600 @3600 CL14</sub></td><td><sub>Netac NV7000 1TB</sub></td></tr>
<tr><td nowrap><sub>i7-11800H</sub></td><td><sub>技嘉 AERO 15 OLED YD 笔记本</sub></td><td><sub>RTX 3080 Laptop</sub></td><td nowrap><sub>2×32GB 海盗船 CMSX64GX4M2A3200C22 @3200 CL22</sub></td><td><sub>三星 980 PRO 2TB</sub></td></tr>
<tr><td nowrap><sub>9950X</sub></td><td><sub>华硕 ROG CROSSHAIR X870E APEX</sub></td><td><sub>RTX 5070 Ti</sub></td><td nowrap><sub>2×24GB 十铨 UD5-7200 @6200 CL28</sub></td><td><sub>三星 980 PRO 2TB、T-FORCE G50 2TB</sub></td></tr>
<tr><td nowrap><sub>9950X</sub></td><td><sub>七彩虹 iGame X870E ULTRA-S</sub></td><td><sub>RTX 4060 Ti 16GB、Arc B580</sub></td><td nowrap><sub>4×32GB 金士顿 KF556C40-32 @5600 CL40</sub></td><td><sub>T-FORCE GE PRO 2TB</sub></td></tr>
<tr><td nowrap><sub>7950X3D</sub></td><td><sub>映泰 X870E VALKYRIE</sub></td><td><sub>RTX 3090 Ti</sub></td><td nowrap><sub>2×32GB 芝奇 F5-6000J3040G32G @6000 CL30</sub></td><td><sub>三星 980 PRO 2TB、梵想 S880 4TB</sub></td></tr>
<tr><td nowrap><sub>7945HX</sub></td><td><sub>铭凡 BD790i</sub></td><td><sub>RTX 4080</sub></td><td nowrap><sub>2×32GB 海盗船 CMSX64GX5M2A5200C44 @6000 CL40</sub></td><td><sub>EDILOCA EN870 2TB、梵想 S900Pro 2TB</sub></td></tr>
<tr><td nowrap><sub>5980HX</sub></td><td><sub>华硕 ROG Strix G513QY 笔记本</sub></td><td><sub>RX 6800M</sub></td><td nowrap><sub>2×16GB 金士顿 KF3200C20S4/16G @3200 CL20</sub></td><td><sub>2 × 三星 970 EVO Plus 2TB</sub></td></tr>
<tr><td nowrap><sub>9800X3D</sub></td><td><sub>华硕 ROG CROSSHAIR X670E EXTREME</sub></td><td><sub>RTX 5070 Ti</sub></td><td nowrap><sub>2×32GB 海盗船 CMP64GX5M2B6000Z30 @6000 CL30</sub></td><td><sub>致态 TiPro9000 2TB、西数 SN850X 4TB、英睿达 T705 2TB、ORICO O7000 4TB</sub></td></tr>
<tr><td nowrap><sub>9800X3D</sub></td><td><sub>华擎 X670E Taichi Carrara</sub></td><td><sub>RTX 4080 SUPER</sub></td><td nowrap><sub>2×24GB 芝奇 F5-8000J4048G24G @6200 CL28</sub></td><td><sub>微星 M570 PRO 2TB、addlink G4x4 4TB、三星 980 PRO 2TB、三星 970 EVO Plus 2TB</sub></td></tr>
<tr><td nowrap><sub>9800X3D</sub></td><td><sub>华擎 X870E Taichi OCF</sub></td><td><sub>RX 9070 XT</sub></td><td nowrap><sub>2×24GB 芝奇 F5-8000J4048G24G @8000 CL38</sub></td><td><sub>金胜维 XG7000 2TB</sub></td></tr>
<tr><td nowrap><sub>9700X</sub></td><td><sub>华硕 ROG CROSSHAIR X870E HERO</sub></td><td><sub>3 × RTX 5060 Ti 16GB</sub></td><td nowrap><sub>2×48GB 芝奇 F5-5200J4040A48G @5200 CL40</sub></td><td><sub>西数 SN550 500GB、三星 870 EVO 2TB、金士顿 A400 480GB、十铨 EX2 1TB、T-FORCE 256GB</sub></td></tr>
<tr><td nowrap><sub>8700G</sub></td><td><sub>微星 B850M POWER</sub></td><td><sub>RX 9070 XT</sub></td><td nowrap><sub>2×32GB 金士顿 KF556C36-32 @6000 CL32</sub></td><td><sub>群联 E16 主控 1TB</sub></td></tr>
<tr><td nowrap><sub>7800X3D</sub></td><td><sub>华硕 ROG STRIX X670E-I GAMING WIFI</sub></td><td><sub>RTX 4070 Ti SUPER</sub></td><td nowrap><sub>2×32GB 芝奇 F5-6000J3040G32G @6000 CL30</sub></td><td><sub>西数 SN850X 2TB</sub></td></tr>
<tr><td nowrap><sub>7700X</sub></td><td><sub>华硕 ROG STRIX B650E-I GAMING WIFI</sub></td><td><sub>核显</sub></td><td nowrap><sub>2×16GB Mushkin MLX5C680BGGP16G @6000 CL30</sub></td><td><sub>金胜维 XG7000 1TB</sub></td></tr>
</table>

你的硬件不在表里、读数又不对的话，[告诉我们](https://github.com/kyzh99610/rigwise/issues/new/choose) 就是最有用的帮助。

## 多语言

界面支持简体中文、繁體中文、English、日本語、한국어、Deutsch、Français、Español、Português (Brasil)、Русский。默认跟随 Windows 的显示语言；也可以在安装程序里选，或者在 设置 → 外观和窗口 里随时切换。想帮忙改进翻译或增加新语言，请看 `app/src/locales/` 和 CLAUDE.md 里的 “Translations” 一节。

## 安全原则

- 扫描只读取信息，不改动任何东西；安装、清理、修复都要你点确认。只有查病毒例外：查到病毒会由 Microsoft Defender 按它自己的设置自动处理，第一次扫描前会先问你。
- 安装驱动、系统更新、修改注册表之前先创建系统还原点。
- 只从官方来源下载：winget 官方源、Windows Update、微软更新目录、Intel / AMD / NVIDIA 官网。
- 官方网站也可能被黑、安装包被人下毒，所以软件更新的安装包要过五关：SHA-256 和微软 winget 官方清单一致；数字签名有效；**签名者和已装的版本相同**；**新版本发布满 3 天**（设置里可改）；Defender 扫描没查出问题。签名者对不上的、刚发布的、没有签名能说明来历的、Defender 没扫成又没有别的杀毒软件在保护的，都会先拦下来问你。
- 每一步操作都记录在 `%LOCALAPPDATA%\RigWise\logs`。

## 下载和安装

在 [Releases](../../releases) 页面下载 `RigWise_x.y.z_x64-setup.exe`，双击安装（装到 Program Files，安装时会请求一次管理员权限；以前装在用户目录里的旧版会被自动替换，数据和设置保留）。系统要求：Windows 10 / 11 64 位。

用管理员账户时，安装版每次启动会先请求管理员权限（Windows 弹出 UAC 提示），因为安装驱动和系统更新、修复系统、读取传感器和硬盘详细数据需要管理员权限：点“是”可以用全部功能；点“否”程序也会打开，以普通权限运行，可以扫描，需要时再点“以管理员身份重新打开”。标准（非管理员）账户不会弹提示，直接以普通权限运行。不想每次启动都被问，可以在“设置 → 外观和窗口”里关掉“启动时请求管理员权限”。

升级时直接运行新版安装程序：机灵正在运行的话，安装程序会先问一声，再让它自己退出；如果它正在安装更新、清理或做测试，会等它做完后让你点“重试”。从 0.6.0 升级时，安装程序会提示你先手动退出旧版。

安装包目前没有购买代码签名证书，第一次运行时 Windows 可能提示“Windows 已保护你的电脑”：点“更多信息”→“仍要运行”即可。可以用发布页上写的 SHA-256 核对下载的文件没有被改过（PowerShell：`Get-FileHash RigWise_*.exe`）。从 0.6 之后的版本起，安装包由 GitHub 从源代码自动打包，并附有 GitHub 签发的来源证明：装了 [GitHub CLI](https://cli.github.com/) 的话，运行 `gh attestation verify RigWise_x.y.z_x64-setup.exe -R kyzh99610/rigwise`，通过就说明它确实出自这个仓库、没被改过。只从这个仓库的发布页下载，其他网站上的安装包可能被人改过。

**机灵完全免费。** 它由 [kyzh99610](https://github.com/kyzh99610) 开发，官方安装包只在 [github.com/kyzh99610/rigwise](https://github.com/kyzh99610/rigwise/releases) 发布。如果有人向你收费，或者在别的网站提供“破解版”“专业版”，那不是官方的，可能被改过。

装好以后，机灵会自己检查新版本（每 6 小时一次，可在 设置 → 关于和更新 关掉）。新版本在后台下载，下载完先核对机灵自己的更新签名、SHA-256 和数字签名，再用 Defender 扫描；你点“重启并更新”才会安装，装好后自动重新打开。网络慢或者不稳定时，下载断了会接着下，不用从头开始。想自己核对的话，每个发布都附有 `.minisig` 签名文件，可以用 [minisign](https://jedisct1.github.io/minisign/) 检查：`minisign -Vm RigWise_x.y.z_x64-setup.exe -P RWS6gOSXM8wrejgwu8cYtQ+wJCjUZfxsN8CBlzrkcTWd+wP8kAZWSR3D`。

### 代码签名政策

目前发布的版本都还没有代码签名。下载的文件可以按上面的办法核对：GitHub 的来源证明，或者机灵自己的更新签名（minisign）。以后有了证书，只有这个仓库的源代码在 GitHub Actions 上自动打出来的文件才会被签名，每次签名都要维护者手动批准。提交者、审核者和批准者：[kyzh99610](https://github.com/kyzh99610)（仓库所有者）。

### 隐私

机灵不收集个人信息，也不向开发者发送任何数据。它连接哪些服务器、什么时候连接，见 [隐私说明](PRIVACY.md)。

## 从源代码编译

需要：[Rust](https://rustup.rs/)（stable，MSVC 工具链）、[Node.js](https://nodejs.org/) 20 以上、Visual Studio Build Tools（C++ 桌面开发）。

```powershell
cd app
npm ci
npm run tauri dev      # 开发版
npm run release        # 安装包，输出在 app\src-tauri\target\release\bundle\nsis\
```

测试：

```powershell
cd app
npx tsc --noEmit
cd src-tauri
cargo test --lib
```

## 技术栈

Rust + [Tauri 2](https://tauri.app/)，前端是不依赖框架的 TypeScript。直接调用 Windows API：Windows Update Agent COM、WMI、PDH、NtQuerySystemInformation、DXGI、NVIDIA NVML、AMD ADLX、Intel IGCL、DeviceIoControl 等。

## 反馈和帮助

读数不对、硬件没认出来、软件出问题或者有建议，在机灵里点 **设置 → 反馈和支持**：机灵会生成一份去掉电脑名、用户名和序列号的诊断报告，先给你看，再复制下来、打开 GitHub 上对应的反馈表单。没有 GitHub 账号的话，可以把报告保存到桌面发给别人。机灵自己不会上传任何东西。

- [新建 Issue](https://github.com/kyzh99610/rigwise/issues/new/choose) · [讨论区](https://github.com/kyzh99610/rigwise/discussions) · [获取帮助](SUPPORT.md) · [参与](CONTRIBUTING.md)
- 安全漏洞请私密报告，见 [SECURITY.md](SECURITY.md)。

## 作者

由 [kyzh99610](https://github.com/kyzh99610) 打造、实机测试和发布。每个版本的传感器读数、内存时序、更新和清理流程，都在 [上面这些电脑](#实测过的电脑) 上核对，并和 HWiNFO、nvidia-smi 等工具对照。

## 许可证

本项目以 [GNU GPL v3.0](LICENSE) 发布。

第三方组件：

- `app/src-tauri/pawnio/` 里的 PawnIO 模块来自 [namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules)，使用 LGPL-2.1 许可，原样附带（见该目录下的 `COPYING` 和 `SOURCE.md`）。PawnIO 驱动本身不随本项目分发，由用户确认后从官方下载。
- 读取 NVIDIA 显卡体质分的代码（`app/src-tauri/src/nvasic.rs`）移植自 [Panchovix/nvidia-asic-quality](https://github.com/Panchovix/nvidia-asic-quality)，使用 MIT 许可（见 `app/src-tauri/licenses/nvidia-asic-quality.txt`）。
- Tauri 和其他 Rust / npm 依赖各自使用 MIT、Apache-2.0 等许可。

RigWise 与文中提到的任何商业软件或硬件厂商都没有关联，相关名称和商标归各自所有者。
