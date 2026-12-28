export function baseName(name: string): string {
  return name.slice(name.lastIndexOf("/") + 1);
}

export function fileSize(bytes: number | undefined): string {
  if (bytes === undefined) return "Size unknown";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
