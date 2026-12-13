// Builds the installer like `npm run tauri build`, but rewrites the builder's home folder to "~"
// in paths that Rust embeds in the exe (dependency source paths kept for panic messages), so a
// published installer doesn't carry the builder's Windows user name. Extra arguments go to tauri build.
import { spawnSync } from "node:child_process";
import os from "node:os";

const flags = [process.env.CARGO_ENCODED_RUSTFLAGS, `--remap-path-prefix=${os.homedir()}=~`]
  .filter(Boolean)
  .join("\x1f");
const r = spawnSync("npm", ["run", "tauri", "build", "--", ...process.argv.slice(2)], {
  stdio: "inherit",
  shell: true,
  env: { ...process.env, CARGO_ENCODED_RUSTFLAGS: flags },
});
process.exit(r.status ?? 1);
