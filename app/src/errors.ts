// An error in a page that nothing there handled goes into RigWise's log (lib.rs `page_error`): a
// release has no console, so a button that did nothing used to leave no trace of why.
import { invoke } from "@tauri-apps/api/core";

export function logErrors(page: string) {
  const send = (e: unknown) => {
    const text = e instanceof Error ? e.stack || `${e.name}: ${e.message}` : typeof e === "string" ? e : JSON.stringify(e);
    invoke("page_error", { text: `${page}: ${text}` }).catch(() => {});
  };
  addEventListener("error", (e) => send(e.error ?? `${e.message} (${e.filename}:${e.lineno})`));
  addEventListener("unhandledrejection", (e) => send(e.reason));
}
