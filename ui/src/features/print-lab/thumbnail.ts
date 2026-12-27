const DATA_IMAGE = /^data:image\/(png|jpeg|jpg|webp|gif);base64,[A-Za-z0-9+/]+=*$/;

/** Keep printer thumbnails to a data:image base64 URI. */
export function safePrintThumbnail(src: string | null | undefined): string | null {
  if (!src) return null;
  const trimmed = src.trim();
  return DATA_IMAGE.test(trimmed) ? trimmed : null;
}
