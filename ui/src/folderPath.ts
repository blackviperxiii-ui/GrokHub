function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code < 32 || code === 127) return true;
  }
  return false;
}

/**
 * Validates a folder path before saving it. Returns the trimmed path (or `""`
 * when `allowEmpty` is true), or throws an Error with a plain message so UI
 * callers can display it inline via `errorText`.
 */
export function checkFolderPath(
  raw: string,
  { allowEmpty = false }: { allowEmpty?: boolean } = {},
): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    if (allowEmpty) return "";
    throw new Error("Enter a full folder path.");
  }
  if (hasControlChar(trimmed) || /[<>"|?*]/.test(trimmed)) {
    throw new Error(`${trimmed} isn't a full folder path.`);
  }
  const posixAbs = trimmed.startsWith("/");
  const winDriveAbs = /^[A-Za-z]:[\\/]/.test(trimmed);
  const uncAbs = /^\\\\[^\\/]+[\\/][^\\/]+/.test(trimmed);
  if (!posixAbs && !winDriveAbs && !uncAbs) {
    throw new Error(`${trimmed} isn't a full folder path.`);
  }
  return trimmed;
}
