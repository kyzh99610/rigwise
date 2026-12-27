# Contributing · 参与

[English](#english) · [中文](#中文)

## English

**The most useful help is a hardware report.** However many PCs the maintainer has, they can't cover every combination of motherboard, BIOS, sensor chip and brand PC. Run RigWise as administrator on your PC, and when a reading is wrong or hardware isn't recognised, use Settings → Feedback and support, with the diagnostic report and a screenshot of the same reading in HWiNFO or the BIOS. Board sensor tables, memory-timing register layouts and SMU tables were all added from data like that.

**Translations:** the interface text is in `app/src/locales/<language>.json`, the Simplified Chinese source on the left and the translation on the right. Run `cd app; npm run i18n` afterwards.

**Code:** the Rust (Tauri 2) backend is in `app/src-tauri/src`, the frontend in `app/src/main.ts`. Before sending a change run `npx tsc --noEmit`, `node scripts/i18n.mjs --strict` and `npm run page-test` in `app`, and `cargo test --lib` in `app/src-tauri`. The page test drives the interface in an invisible Edge or Chrome window and takes about 3 minutes. Every user-visible string goes through `tr!` / `t()` and is translated into all 9 languages. For a new feature, open an issue first. The safety rules (scans change nothing, downloads only from official sources, low-level access is read-only, with its one exception) are in `CLAUDE.md`; how each module works and what was measured on which PC is in [`docs/notes`](docs/notes).

Contributions are released under the GPL-3.0.

## 中文

**最有用的帮助是硬件报告。** 作者手上的电脑再多，也覆盖不了所有主板、BIOS、传感器芯片和品牌机的组合。在你的电脑上以管理员身份打开机灵，读数不对或硬件没认出来时，用 设置 → 反馈和支持 提交，附上诊断报告和 HWiNFO 或 BIOS 里同一读数的截图。主板传感器的对照表、内存时序的寄存器布局和 SMU 表都是照着这样的数据加上的。

**翻译**：界面文字在 `app/src/locales/<语言>.json`，左边是简体中文原文，右边是译文。改完运行 `cd app; npm run i18n` 检查。

**代码**：Rust（Tauri 2）后端在 `app/src-tauri/src`，前端是 `app/src/main.ts`。提交前在 `app` 里运行 `npx tsc --noEmit`、`node scripts/i18n.mjs --strict` 和 `npm run page-test`，在 `app/src-tauri` 里运行 `cargo test --lib`。页面测试会在看不见的 Edge 或 Chrome 窗口里操作界面，大约三分钟。用户看到的文字都要经过 `tr!` / `t()`，并在 9 种语言里都有译文。新功能请先开一个 Issue 说说想法。安全规则（扫描不改动任何东西、只从官方来源下载、底层只读，唯一的例外也写在里面）见 `CLAUDE.md`；各模块的做法和每台电脑上的实测记录在 [`docs/notes`](docs/notes)（英文）。

提交的代码以 GPL-3.0 发布。
