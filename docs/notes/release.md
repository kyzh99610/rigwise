# Installer and releases

Files: `.github/workflows/release.yml`, `app/scripts/release.mjs`, `app/scripts/sign-update.py`, `app/src-tauri/nsis/hooks.nsh`. Only the lead publishes; the signing key is described in `app.md` (self-update).

The rules that always apply are in [CLAUDE.md](../../CLAUDE.md); what was measured on which PC is in [pcs](pcs).

## Building, publishing, verifying

- Installer: `npm run release` → `app\src-tauri\target\release\bundle\nsis\`.
- It is `tauri build` with `--remap-path-prefix=<home>=~`, because a plain build embeds the builder's user-folder path (dependency source paths) in the exe; use it for anything published.
- It installs per machine (Program Files, UAC at install): the elevated app must not run from a folder a normal-rights process can write.
- `nsis/hooks.nsh` removes an old per-user copy from `%LOCALAPPDATA%\RigWise` first by deleting its files and its HKCU uninstall entry (not by running its uninstall.exe, which sits in that writable folder; the folder is also the data folder, and the data stays).
- Every push to a branch and every pull request runs `.github/workflows/check.yml` (tsc, `i18n --strict`, `cargo test --lib --locked` on windows-latest), so a branch shows on GitHub whether it passes before the lead merges it.
- Releases are built by GitHub Actions (`.github/workflows/release.yml`), not on a PC: the lead bumps the version in tauri.conf.json, Cargo.toml and package.json, pushes, then pushes tag `v<version>`.
- The workflow checks, tests, builds, attaches a build-provenance attestation, signs the installer for the updater (job `sign`, environment `release`) and creates a draft release with the installer and its `.minisig`;
  the lead writes the notes and publishes it, and only then does the in-app updater offer it (the notes text is shown in the app).
- The GitHub side is English first since 2026-12-23 (the maintainer's decision, for visitors): the release title is "RigWise <version>", the notes hold a short English part, then the same in Chinese under the heading `## 中文说明`, then a line `---` and the template's download part.
- The window shows only the part above that line in its own language (`notesText` in main.ts); copies up to 0.8.27 show the first 4000 characters of the whole text, so keep both parts together below that.
- README.md is English and README.zh-CN.md Chinese, so a new feature goes into both; the helper pages and the issue forms hold both languages, English first.
- The pictures in `docs/screenshots` are the real window with this PC's recorded scan results and the computer name replaced: no picture may show a name, a serial number or someone's private programs.
- Published releases are immutable, `v*` tags can't be moved or deleted, and `main` can't be force-pushed (repository settings).
- Users verify with `gh attestation verify <file> -R kyzh99610/rigwise`.
- If a tag build fails, re-run the workflow; a broken release takes the next patch number (tags can't be deleted).
- Actions in workflows are pinned to commit SHAs (Dependabot updates them).
- The build job also keeps `rigwise.pdb` for 90 days (artifact `symbols`): with it an offset in a user's `crash-*.txt` becomes a function name. The step may fail without stopping the release (`continue-on-error`).
