# 机灵 RigWise

**开源、免费的 Windows 电脑保养与硬件工具箱。** 一个程序里包含：软件 / 驱动 / Windows 更新、垃圾和注册表清理、系统修复、硬盘健康、硬件信息、实时监控、跑分和稳定性测试。

很多同类工具的好功能都放在付费版里，或者分散在五六个不同的软件里。RigWise 把常用的部分重新独立实现了一遍，用 GPL-3.0 开源，任何人都可以免费使用、检查和改进。

> 界面支持 10 种语言（见下面的“多语言”）。English summary below.

![实时监控（深色模式）](docs/screenshot-monitor.png)

## 功能

| 模块 | 能做什么 |
|---|---|
| 软件更新 | 通过 winget 检查已装软件的官方新版本，勾选后一键静默更新；显示下载进度，可以边装边下、随时停止；安装包要过五关检查（见“安全原则”）；winget 管不到的软件会标出它靠什么更新（游戏平台、驱动页、软件自己）；新版换了安装包种类的软件可以卸旧装新 |
| 驱动更新 | 通过 Windows Update 和微软更新目录，按设备的硬件 ID 查找经过微软认证的驱动；Intel、AMD（芯片组和显卡）、NVIDIA 的驱动直接和厂商官网的最新版比较，点一下就能下载安装（核对厂商签名，装前建还原点）；海盗船、罗技、NZXT 等外设的配套软件可以直接更新或安装；BIOS 有新版本或缺少厂商公布的安全修复时提醒（机灵自己不会刷 BIOS；Windows 更新有时会提供 BIOS / 固件更新，这类更新默认不勾选，你勾上安装的话会在重启时刷写）；华硕电脑上显示 Armoury Crate 的服务、组件版本和更新失败的原因，能修好“版本登记丢了、更新一直失败”这种故障；列出网卡、声卡、蓝牙、芯片组等设备的驱动年龄 |
| 卸载软件 | 运行软件自己的卸载程序，卸完确认已经移除；之后列出它留下的文件夹、快捷方式、计划任务、服务和注册表项（“卸载残留”，记录 90 天），默认只勾确实属于它的；文件夹移到回收站，注册表项和计划任务先备份，可以在注册表页还原 |
| Windows 更新 | 安装系统更新；更新失败时解释错误代码，并按“从轻到重”给出修复步骤（重置组件、DISM 修复、从微软更新目录下载安装）；系统随后其实已经装好的失败记录会自动去掉 |
| 系统修复 | DISM 和 SFC，带实时进度和结果说明；死机或断电后，找出当时正在写、现在只剩零字节的坏文件，告诉你该重装哪个软件（管理员模式） |
| 硬盘健康 | 读取 SMART / NVMe 健康数据（不装额外软件也能读 NVMe），给出寿命和风险提示 |
| 垃圾清理 | 临时文件、更新缓存、旧安装包、显卡驱动残留；浏览器网页缓存可选（默认不勾，不碰登录状态、记录、书签和密码）；被占用的文件自动跳过 |
| 注册表 | 只清理指向已不存在文件的条目，每一项删除前都导出 `.reg` 备份，可以一键还原 |
| 磁盘空间 | 看清硬盘空间被什么占了：按文件夹逐层查看、最大的文件，并用大白话说明 WinSxS、休眠文件、Windows.old、微信文件、游戏库、WSL 虚拟磁盘等是什么、能不能删、该去哪里清理（只读取，不删除任何东西） |
| 开机启动 | 列出开机自动运行的程序、计划任务和第三方服务，可以关掉不需要的（随时能改回来）；会提示哪些是给这台电脑上没有的硬件用的，比如没有三星硬盘时的 Samsung Magician |
| 硬件信息 | CPU（实测每个核心的真实频率）、缓存、内存条、主板、显卡（NVIDIA 显卡还显示体质分 ASIC Quality，只适合和同型号的卡比）；检查 BIOS 设置和常见问题；核对厂商公开确认过的硬件和固件问题（比如 13、14 代酷睿的 Vmin 问题、出过问题的 SSD 固件）；可选给出超频 / 降压建议（只给建议，不改任何设置） |
| 实时监控 | 每个逻辑处理器的占用、内核态 / 用户态 / 中断 / DPC、休眠状态；进程列表（普通权限也能看全）；内存构成；显卡（NVIDIA 和 AMD 显卡、AMD 核显可看温度、频率、功耗和风扇）；硬盘和网络；最高 / 最低 / 平均值；可无限时长记录到 CSV；可选把读数通过共享内存提供给桌面小部件和脚本（[格式说明](docs/shared-memory.md)） |
| 跑分 | 硬盘顺序 / 随机读写（多种队列深度）、内存带宽和延迟、CPU 单核 / 多核 |
| 稳定性测试 | CPU 满载并逐题校验计算结果（能抓出超频或降压后算错的核心）、Windows 内的内存检测、Windows 内存诊断入口 |

### 可选：底层传感器（PawnIO）

CPU 温度和功耗、功耗墙、内存 SPD 参数和实时时序、主板风扇转速，这些数据 Windows 不让普通程序读取，需要一个内核驱动。RigWise 用的是开源、有正式签名的 [PawnIO](https://pawnio.eu/) 驱动（不会被 Windows Defender 拦截），**只在你在设置里点确认后**才会从官方 GitHub 下载，并核对 SHA-256 和数字签名。目前只读取，风扇、电压、频率这些设置一样都不改。唯一的例外：华硕等主板的固件会锁住风扇传感器的读取接口，RigWise 会像 Linux 和 HWiNFO 一样把这把锁解开（只是让读数能读出来，重启后固件会再锁上）。

## 多语言

界面支持简体中文、繁體中文、English、日本語、한국어、Deutsch、Français、Español、Português (Brasil)、Русский。默认跟随 Windows 的显示语言；也可以在安装程序里选，或者在 设置 → 外观和窗口 里随时切换。想帮忙改进翻译或增加新语言，请看 `app/src/locales/` 和 CLAUDE.md 里的 “Translations” 一节。

## 安全原则

- 扫描只读取信息，不改动任何东西；安装、清理、修复都要你点确认。
- 安装驱动、系统更新、修改注册表之前先创建系统还原点。
- 只从官方来源下载：winget 官方源、Windows Update、微软更新目录、Intel / AMD / NVIDIA 官网。
- 官方网站也可能被黑、安装包被人下毒，所以软件更新的安装包要过五关：SHA-256 和微软 winget 官方清单一致；数字签名有效；**签名者和已装的版本相同**；**新版本发布满 3 天**（设置里可改）；Defender 扫描。签名者对不上或者刚发布的，都会先拦下来问你。
- 每一步操作都记录在 `%LOCALAPPDATA%\RigWise\logs`。

## 下载和安装

在 [Releases](../../releases) 页面下载 `RigWise_x.y.z_x64-setup.exe`，双击安装（装到 Program Files，安装时会请求一次管理员权限；以前装在用户目录里的旧版会被自动替换，数据和设置保留）。系统要求：Windows 10 / 11 64 位。

用管理员账户时，安装版每次启动会先请求管理员权限（Windows 弹出 UAC 提示），因为安装驱动和系统更新、修复系统、读取传感器和硬盘详细数据需要管理员权限：点“是”可以用全部功能；点“否”程序也会打开，以普通权限运行，可以扫描，需要时再点“以管理员身份重新打开”。标准（非管理员）账户不会弹提示，直接以普通权限运行。不想每次启动都被问，可以在“设置 → 外观和窗口”里关掉“启动时请求管理员权限”。

升级时直接运行新版安装程序：机灵正在运行的话，安装程序会先问一声，再让它自己退出；如果它正在安装更新、清理或做测试，会等它做完后让你点“重试”。从 0.6.0 升级时，安装程序会提示你先手动退出旧版。

安装包目前没有购买代码签名证书，第一次运行时 Windows 可能提示“Windows 已保护你的电脑”：点“更多信息”→“仍要运行”即可。可以用发布页上写的 SHA-256 核对下载的文件没有被改过（PowerShell：`Get-FileHash RigWise_*.exe`）。从 0.6 之后的版本起，安装包由 GitHub 从源代码自动打包，并附有 GitHub 签发的来源证明：装了 [GitHub CLI](https://cli.github.com/) 的话，运行 `gh attestation verify RigWise_x.y.z_x64-setup.exe -R kyzh99610/rigwise`，通过就说明它确实出自这个仓库、没被改过。只从这个仓库的发布页或 winget 下载，其他网站上的安装包可能被人改过。

**机灵完全免费。** 它由 [kyzh99610](https://github.com/kyzh99610) 开发，官方安装包只在 [github.com/kyzh99610/rigwise](https://github.com/kyzh99610/rigwise/releases) 发布。如果有人向你收费，或者在别的网站提供“破解版”“专业版”，那不是官方的，可能被改过。

装好以后，机灵会自己检查新版本（每 6 小时一次，可在 设置 → 关于和更新 关掉）。新版本在后台下载，下载完先核对机灵自己的更新签名、SHA-256 和数字签名，再用 Defender 扫描；你点“重启并更新”才会安装，装好后自动重新打开。想自己核对的话，每个发布都附有 `.minisig` 签名文件，可以用 [minisign](https://jedisct1.github.io/minisign/) 检查：`minisign -Vm RigWise_x.y.z_x64-setup.exe -P RWS6gOSXM8wrejgwu8cYtQ+wJCjUZfxsN8CBlzrkcTWd+wP8kAZWSR3D`。

### 代码签名政策

我们正在申请 SignPath Foundation 的免费开源代码签名，目前发布的版本都还没有代码签名。签名生效后：Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/)。只有这个仓库的源代码在 GitHub Actions 上自动打出来的文件才会被签名，每次签名都要维护者手动批准。提交者、审核者和批准者：[kyzh99610](https://github.com/kyzh99610)（仓库所有者）。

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

Rust + [Tauri 2](https://tauri.app/)，前端是不依赖框架的 TypeScript。直接调用 Windows API：Windows Update Agent COM、WMI、PDH、NtQuerySystemInformation、DXGI、NVML、AMD ADLX、DeviceIoControl 等。

## 反馈和帮助

读数不对、硬件没认出来、软件出问题或者有建议，在机灵里点 **设置 → 反馈和支持**：机灵会生成一份去掉电脑名、用户名和序列号的诊断报告，先给你看，再复制下来、打开 GitHub 上对应的反馈表单。没有 GitHub 账号的话，可以把报告保存到桌面发给别人。机灵自己不会上传任何东西。

- [新建 Issue](https://github.com/kyzh99610/rigwise/issues/new/choose) · [讨论区](https://github.com/kyzh99610/rigwise/discussions) · [获取帮助](SUPPORT.md) · [参与](CONTRIBUTING.md)
- 安全漏洞请私密报告，见 [SECURITY.md](SECURITY.md)。

## 作者

由 [kyzh99610](https://github.com/kyzh99610) 打造、实机测试和发布。每个版本的传感器读数、内存时序、更新和清理流程，都在 i9-13900KS（ROG STRIX Z690-A D4、RTX 5070）、Ryzen 9 7950X3D（BIOSTAR X870E VALKYRIE）等多台电脑上逐项核对过，并和 HWiNFO、nvidia-smi 等工具对照。

## 许可证

本项目以 [GNU GPL v3.0](LICENSE) 发布。

第三方组件：

- `app/src-tauri/pawnio/` 里的 PawnIO 模块来自 [namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules)，使用 LGPL-2.1 许可，原样附带（见该目录下的 `COPYING` 和 `SOURCE.md`）。PawnIO 驱动本身不随本项目分发，由用户确认后从官方下载。
- 读取 NVIDIA 显卡体质分的代码（`app/src-tauri/src/nvasic.rs`）移植自 [Panchovix/nvidia-asic-quality](https://github.com/Panchovix/nvidia-asic-quality)，使用 MIT 许可（许可声明在该文件开头和 `app/src-tauri/licenses/nvidia-asic-quality.txt`）。
- Tauri 和其他 Rust / npm 依赖各自使用 MIT、Apache-2.0 等许可。

RigWise 与文中提到的任何商业软件或硬件厂商都没有关联，相关名称和商标归各自所有者。

---

## English

**RigWise** is a free, open-source (GPL-3.0) all-in-one PC maintenance and hardware toolkit for Windows 10/11:

- **Updates:** software via winget (with download progress, installing one app while the next downloads; programs winget doesn't track are labelled with how they get their updates, and an app whose new version comes in another kind of installer can be replaced), certified drivers via Windows Update and the Microsoft Update Catalog (searched by exact hardware ID), Intel, AMD (chipset and graphics) and NVIDIA drivers checked against the makers' own sites and installed in one click (maker's signature checked, restore point first), the companion apps of peripherals (Corsair, Logitech, NZXT …) updated or installed from their cards, a BIOS notice (RigWise itself never flashes a BIOS; Windows Update sometimes offers BIOS / firmware updates, which are never ticked by default and, if you tick and install one, flash during the next restart), and Windows Update with error explanations and a repair ladder; on ASUS PCs, the state of Armoury Crate (services, component versions, failed updates) with a repair for lost version entries.
- **Uninstall:** runs a program's own uninstaller and checks that it is gone, then lists what it left behind (folders, shortcuts, scheduled tasks, services and registry entries, remembered for 90 days), with only what provably belongs to it ticked; folders go to the Recycle Bin, registry entries and tasks are backed up first and can be restored on the registry page.
- **Cleanup and repair:** junk cleanup (browser caches optional and never ticked by default; sign-ins, history, bookmarks and passwords are never touched), a disk space analyser (what takes the space, folder by folder and the largest files, with plain explanations of known items such as WinSxS, the hibernation file, Windows.old, WeChat files, game libraries and WSL disks, and where to clean them; read-only), a cautious registry cleaner that backs up every key to `.reg` before deleting it, a startup manager (programs, scheduled tasks and third-party services; every change can be switched back, and it points out tools for hardware the PC doesn't have, such as Samsung Magician without a Samsung drive), DISM/SFC, and after a freeze or power cut a check for files that were being written and now hold only zero bytes.
- **Hardware:** detailed hardware info with real measured per-core clocks and the ASIC quality of NVIDIA cards, a check against hardware and firmware defects the makers have publicly confirmed (such as Intel's 13th/14th-gen Vmin shift or faulty SSD firmware), SMART/NVMe drive health, and a live monitor (per-logical-processor load, kernel/DPC time, processes, memory, GPU, disk, network, CSV logging), optionally shared with other programs through [shared memory](docs/shared-memory.md).
- **Testing:** disk, memory and CPU benchmarks, plus stability tests (verified CPU burn-in and an in-Windows memory test).

The optional low-level sensors (CPU temperature and power, power limits, SPD and live memory timings, fan speeds) use the signed, open-source PawnIO driver. It is downloaded from its official release only after you confirm, and it only reads: no fan, voltage or clock setting is ever changed. The one exception is the lock that some boards' firmware (ASUS) puts on the fan-sensor ports: RigWise clears it, as Linux and HWiNFO do, so the readings come through; the firmware sets it again at the next start.

The interface is available in 简体中文, 繁體中文, English, 日本語, 한국어, Deutsch, Français, Español, Português (Brasil) and Русский. It follows the Windows display language by default; you can also pick one in the installer or in Settings.

Download `RigWise_x.y.z_x64-setup.exe` from [Releases](../../releases) (Windows 10/11, 64-bit). The installer isn't code-signed yet, so SmartScreen may warn on first run: choose "More info" → "Run anyway", and compare the file with the SHA-256 on the release page. Releases after 0.6.0 are built by GitHub Actions and carry a build-provenance attestation: `gh attestation verify RigWise_x.y.z_x64-setup.exe -R kyzh99610/rigwise`. Software updates inside RigWise must match the winget manifest hash, be signed by the same publisher as the installed program, and (by default) have been out for 3 days, so a hacked vendor site can't slip a poisoned installer through. RigWise checks for its own new versions every 6 hours (turn it off in Settings → About and updates), downloads them in the background, checks the RigWise update signature, SHA-256 and Authenticode signature, scans the file with Defender, and installs only when you click "Restart and update". Each release also carries that signature as a `.minisig` file; check it yourself with [minisign](https://jedisct1.github.io/minisign/): `minisign -Vm RigWise_x.y.z_x64-setup.exe -P RWS6gOSXM8wrejgwu8cYtQ+wJCjUZfxsN8CBlzrkcTWd+wP8kAZWSR3D`. To build it yourself, see the commands above (Rust stable with the MSVC toolchain, Node 20+).

### Feedback and help

For a wrong reading, unrecognised hardware, a bug or an idea, open **Settings → Feedback and support** in RigWise: it builds a diagnostic report without the computer name, user name or serial numbers, shows it to you first, copies it and opens the matching form on GitHub. Without a GitHub account, save the report to your desktop and send it to someone. RigWise itself uploads nothing. [Open an issue](https://github.com/kyzh99610/rigwise/issues/new/choose) · [Discussions](https://github.com/kyzh99610/rigwise/discussions) · [Getting help](SUPPORT.md) · [Contributing](CONTRIBUTING.md). Please report security problems privately: see [SECURITY.md](SECURITY.md).

### Author

Built, tested on real hardware and released by [kyzh99610](https://github.com/kyzh99610). RigWise is free: the only official installers are on [this repository's releases page](https://github.com/kyzh99610/rigwise/releases). If someone charged you for it, or offers a "pro" or "cracked" edition elsewhere, it isn't the official one and may have been modified. Sensor readings, memory timings, updates and cleanup are checked on several PCs, among them an i9-13900KS (ROG STRIX Z690-A D4, RTX 5070) and a Ryzen 9 7950X3D (BIOSTAR X870E VALKYRIE), and compared with tools such as HWiNFO and nvidia-smi.

### Code signing policy

We have applied for free open-source code signing from SignPath Foundation; current releases are not code-signed yet. Once it is in place: Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

- Only files built automatically by GitHub Actions from this repository's source code are signed, and every signing request is approved by hand.
- Committers and reviewers: [kyzh99610](https://github.com/kyzh99610) (repository owner)
- Approvers: [kyzh99610](https://github.com/kyzh99610) (repository owner)

### Privacy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it, except for the update check on GitHub described in the [privacy policy](PRIVACY.md), which can be turned off. See the privacy policy for every server RigWise connects to and when.
