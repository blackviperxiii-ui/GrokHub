/** The last part of a folder path, for a folder with no project row. */
export function folderName(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** A chat bound to a Code project: its sessions and runners live in the
 * Editor (Projects / Helpers), not in Chat Hangout, History or Agents. */
export function isCodeSession(row: { project?: string | null; main?: boolean }): boolean {
  return !row.main && !!row.project;
}
