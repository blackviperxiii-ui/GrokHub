import type { CodeFileEntry, CodeFileListing } from "../../api";

/** Caps so a huge tree still returns something for Ctrl+P without hanging. */
export const QUICK_OPEN_MAX_FILES = 2000;
export const QUICK_OPEN_MAX_DIRS = 200;

/** Walk folders with `list` (BFS) and collect file entries for quick-open. */
export async function collectProjectFiles(
  list: (path: string, offset?: number) => Promise<CodeFileListing>,
  opts?: { maxFiles?: number; maxDirs?: number },
): Promise<CodeFileEntry[]> {
  const maxFiles = opts?.maxFiles ?? QUICK_OPEN_MAX_FILES;
  const maxDirs = opts?.maxDirs ?? QUICK_OPEN_MAX_DIRS;
  const files: CodeFileEntry[] = [];
  const queue: string[] = [""];
  let dirsSeen = 0;
  while (queue.length > 0 && files.length < maxFiles && dirsSeen < maxDirs) {
    const at = queue.shift()!;
    dirsSeen += 1;
    let offset = 0;
    while (files.length < maxFiles) {
      let listing: CodeFileListing;
      try {
        listing = offset === 0 ? await list(at) : await list(at, offset);
      } catch {
        break;
      }
      for (const entry of listing.entries) {
        if (entry.dir) {
          if (dirsSeen + queue.length < maxDirs) queue.push(entry.path);
        } else {
          files.push(entry);
          if (files.length >= maxFiles) break;
        }
      }
      if (!listing.more || listing.entries.length === 0) break;
      offset += listing.entries.length;
    }
  }
  return files;
}
