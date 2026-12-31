// Builds the installer like `npm run tauri build`, but rewrites the builder's home folder to "~"
// in paths that Rust embeds in the exe (dependency source paths kept for panic messages), so a
// published installer doesn't carry the builder's Windows user name. Extra arguments go to tauri build.
import { spawnSync } from "node:child_process";
import os from "node:os";
import { fileURLToPath } from "node:url";

const flags = [process.env.CARGO_ENCODED_RUSTFLAGS, `--remap-path-prefix=${os.homedir()}=~`]
  .filter(Boolean)
  .join("\x1f");
const r = spawnSync("npm", ["run", "tauri", "build", "--", ...process.argv.slice(2)], {
  stdio: "inherit",
  shell: true,
  env: { ...process.env, CARGO_ENCODED_RUSTFLAGS: flags },
});
if (r.status !== 0) process.exit(r.status ?? 1);
// it also has to start where Windows doesn't
const [exe, check] = ["../src-tauri/target/release/rigwise.exe", "imports.mjs"].map((f) => fileURLToPath(new URL(f, import.meta.url)));
process.exit(spawnSync(process.execPath, [check, exe], { stdio: "inherit" }).status ?? 1);
