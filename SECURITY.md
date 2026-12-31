# Security · 安全问题

[English](#english) · [中文](#中文)

## English

### How to report

**Please don't put a security problem in a public issue or discussion.** Use GitHub's private vulnerability reporting, which only the maintainer can see:

- open <https://github.com/kyzh99610/rigwise/security/advisories/new>, or
- the repository page → Security → Report a vulnerability, or
- in RigWise: Settings → Feedback and support → Security vulnerability.

It needs a free GitHub account. Please give the RigWise version, the Windows version, how to reproduce it and what you think it allows.

### What counts

RigWise runs with administrator rights, downloads and runs installers, deletes files and registry entries, reads damaged drives, wipes drives, and can load a kernel driver (PawnIO) to read sensors. Please report these privately:

- a normal-rights program getting RigWise's administrator rights to work for it: swapping an installer or DLL RigWise is about to run, making it delete or change other files or registry keys, having it import a .reg backup, abusing a folder it creates;
- getting around the installer checks (SHA-256, Authenticode signature, same publisher, waiting time, Defender) or the signature of RigWise's own updates;
- RigWise downloading from an unofficial source or without HTTPS;
- RigWise sending personal data anywhere, or a diagnostic report that still holds something it should have removed (computer name, user name, serial numbers …);
- a damaged or specially made drive or image that gets RigWise to run code or to write where it shouldn't when it looks for lost files;
- RigWise writing to a drive it should only read (data recovery, rescue mode), or wiping a drive other than the one you confirmed;
- the low-level driver (PawnIO): RigWise writing a hardware register it shouldn't, or another program reading or writing hardware through RigWise.

Wrong readings, unrecognized hardware and interface problems are not security issues: please use the normal issue forms.

A known limit: a USB stick has no file permissions, so any program on a PC it was plugged into can change the RigWise on it. Settings → USB edition on your own PC compares the copy and can write it again.

### Supported versions

Only the latest release is fixed. RigWise checks for updates itself (Settings → About and updates).

### Response

RigWise is maintained by one person. You'll get an answer as soon as possible, but there is no guaranteed time. A fix ships in a new release whose notes say what was fixed, and, if you like, thank you by name.

## 中文

### 怎么报告

**请不要在公开的 Issue 或讨论区里写安全漏洞。** 用 GitHub 的私密漏洞报告，只有作者能看到：

- 打开 <https://github.com/kyzh99610/rigwise/security/advisories/new>，或者
- 仓库页 → Security → Report a vulnerability，或者
- 机灵里 设置 → 反馈和支持 → 安全漏洞。

需要一个免费的 GitHub 账号。请写清楚机灵的版本、Windows 版本、怎么重现，以及你认为能造成什么后果。

### 哪些算安全问题

机灵以管理员权限运行，会下载并运行安装程序、删除文件和注册表项，读取损坏的硬盘，清空硬盘，还能加载内核驱动（PawnIO）读传感器。下面这些都请私密报告：

- 普通权限的程序借机灵的管理员权限做事：替换它要运行的安装包或 DLL、让它删除或改动别的文件和注册表项、借它导入 .reg 备份、利用它创建的文件夹等；
- 绕过安装包的检查（SHA-256、数字签名、同一发行商、等待时间、Defender）或机灵自动更新的签名；
- 机灵从非官方来源下载东西，或者在 HTTPS 之外下载；
- 机灵把个人信息发到网上，或者诊断报告里漏掉了该去掉的个人信息（电脑名、用户名、序列号等）；
- 找回文件时，损坏的或者特意做出来的硬盘、镜像能让机灵运行代码，或者写到不该写的地方；
- 机灵写了本来只该读取的盘（数据恢复、救援模式），或者清空的不是你确认的那块盘；
- 底层驱动（PawnIO）相关：机灵写了不该写的硬件寄存器，或者别的程序能借机灵读写硬件。

读数不准、硬件没认出来、界面问题这些不是安全问题，请用普通的 Issue 表单。

一个已知的限制：U 盘没有文件权限，插过的电脑上任何程序都能改掉上面的机灵。回到自己的电脑，在 设置 → U 盘版 里可以检查那份有没有变，也能重新写一份。

### 支持的版本

只修最新版本。机灵会自己检查并提示更新（设置 → 关于和更新）。

### 回复

机灵由作者一个人维护，会尽快回复，但不保证时间。修好后会发布新版本，在更新说明里写明修了什么；如果你愿意，会在说明里感谢你。
