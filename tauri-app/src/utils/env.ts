export function isTauri(): boolean {
  // __TAURI_INTERNALS__ 在 Tauri webview 中恒存在（与 withGlobalTauri 无关）；
  // __TAURI__ 全局已随 withGlobalTauri:false 关闭
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}
