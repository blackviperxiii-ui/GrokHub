/** Full UI remount. Extracted so tests can stub it without redefining location. */
export function reloadUi(): void {
  window.location.reload();
}
