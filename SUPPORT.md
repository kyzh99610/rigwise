# Getting help · 获取帮助

[English](#english) · [中文](#中文)

## English

- **A bug, a wrong reading, unrecognized hardware, a feature request:** in RigWise, open Settings → Feedback and support and pick the matching entry. RigWise builds a diagnostic report without personal data, shows it to you first, copies it and opens the matching form on GitHub. You can also [open an issue](https://github.com/kyzh99610/rigwise/issues/new/choose) here directly.
- **No GitHub account:** Settings → Feedback and support → Diagnostic report → Export saves the report to your desktop (when RigWise runs from a USB stick, to the stick); send the file to whoever gave you RigWise.
- **Questions, how-tos, hardware compatibility:** the [discussions](https://github.com/kyzh99610/rigwise/discussions).
- **Security vulnerabilities:** see [SECURITY.md](SECURITY.md) and report them privately, never in public.

Everyone can read issues and discussions on GitHub: leave out personal information, and check screenshots for user names, file names or accounts.

### What the diagnostic report holds

- **Hardware:** the models, settings and state of the processor, motherboard, BIOS, memory, graphics cards, drives, displays and network adapters, RigWise's advice, and devices that aren't working.
- **Windows:** version, install date, time since the last start, power plan, and the unexpected restarts, blue screens and hardware errors that Windows logged.
- **Antivirus:** which one protects the PC, how current Microsoft Defender's definitions are, when it last scanned, and how many threats are still open. Names and paths of threats are left out.
- **RigWise:** its version, the interface language and a few of its settings.
- **Readings:** this second's live readings and, when RigWise runs as administrator with PawnIO installed, the raw register values of the sensor chips and the memory controller.
- **Names of programs**, where they matter: for example, monitoring software that is using the sensor bus, or a program that keeps crashing.

It leaves out the computer name, the Windows user name, the user folder path, memory module serial numbers, MAC addresses and account SIDs; drive serial numbers were never in it. RigWise doesn't upload the report: it only copies it to the clipboard or saves it to your desktop.

**Export system report to desktop** on the Hardware info page saves a different report, which includes the computer name. So does **Save a report** in the rescue mode, for PCs that no longer start Windows. For a public post, use the diagnostic report.

### No support line

RigWise is free, open-source software with no support phone number or email address. Anyone who asks you for money, remote access to your PC or a password in RigWise's name is not its author.

## 中文

- **软件出问题、读数不对、硬件没认出来、功能建议**：在机灵里点 设置 → 反馈和支持，选对应的一项。机灵会生成一份去掉个人信息的诊断报告让你先看，再复制下来、打开 GitHub 上对应的反馈表单。也可以直接在这里 [新建 Issue](https://github.com/kyzh99610/rigwise/issues/new/choose)。
- **没有 GitHub 账号**：在 设置 → 反馈和支持 → 诊断报告 点“导出”，报告保存到桌面（从 U 盘运行时保存到 U 盘），把文件发给把机灵介绍给你的人。
- **问问题、交流用法、讨论硬件兼容**：[讨论区](https://github.com/kyzh99610/rigwise/discussions)。
- **安全漏洞**：见 [SECURITY.md](SECURITY.md)，用私密报告，不要公开写。

GitHub 上的 Issue 和讨论区所有人都能看到，别写个人信息；截图前看看里面有没有你的用户名、文件名或账号。

### 诊断报告里有什么

- **硬件**：处理器、主板、BIOS、内存、显卡、硬盘、显示器和网卡的型号、设置和状态，机灵给出的建议，没有正常工作的设备。
- **Windows**：版本、安装日期、开机多久了、电源计划，以及 Windows 记下的意外重启、蓝屏和硬件错误。
- **杀毒软件**：是哪一个在保护电脑、Microsoft Defender 的病毒库有多新、上次什么时候扫描、还有几个威胁没处理。不写威胁的名字和文件路径。
- **机灵自己**：版本、界面语言和几项设置。
- **读数**：实时监控这一秒的读数；以管理员身份运行并装了 PawnIO 时，还有传感器芯片和内存控制器的原始寄存器值。
- **有关系的程序名**：比如正占着传感器总线的监控软件，或者老是崩溃的程序。

报告里去掉了：电脑名、Windows 用户名、用户文件夹路径、内存条序列号、网卡地址和账户 SID。硬盘序列号本来就不在里面。机灵自己不会上传报告，只会复制到剪贴板或保存到桌面。

“硬件信息”页的 **导出配置报告到桌面** 是另一份报告，里面有电脑名。救援模式（电脑进不了 Windows 时用）里的 **存一份报告** 也有电脑名。要公开发出去的话，请用诊断报告。

### 没有客服

机灵是免费的开源软件，没有客服电话或邮箱。任何以机灵名义向你收钱、要你远程控制电脑或要你提供密码的人，都不是作者。
