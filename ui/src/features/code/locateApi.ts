import { createContext } from "react";
import { call } from "../../transport";
import type { Place } from "./locations";

/** The chat whose folder the paths in its output belong to. Without one,
 * output is plain text. */
export const OutputChat = createContext<string | undefined>(undefined);

/** A few lines of a file, as `code_file_range` returns them. */
export interface Excerpt {
  path: string;
  /** The number of the first line. */
  start: number;
  lines: string[];
  /** How many lines the file has now. */
  total: number;
}

export function fileRange(conversationId: string, { path, line }: Place): Promise<Excerpt> {
  return call<Excerpt>("code_file_range", { path, line, conversationId });
}

export function openEditor(conversationId: string, { path, line, column }: Place): Promise<void> {
  return call<void>("code_open_editor", { path, line, column, conversationId });
}
