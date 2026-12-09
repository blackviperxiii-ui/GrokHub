declare module "../mock-tauri.mjs" {
  export function initScript(theme?: string): string;
  export function settings(theme?: string): Record<string, unknown>;
  export function capabilities(): Record<string, unknown>;
}
