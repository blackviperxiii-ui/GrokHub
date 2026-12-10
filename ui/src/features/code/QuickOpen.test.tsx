import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

const api = vi.hoisted(() => ({ codeFilesWalk: vi.fn() }));

vi.mock("../../api", () => api);

import QuickOpen, { quickOpenCappedNote } from "./QuickOpen";

const file = (path: string) => ({ name: path.split("/").pop() ?? path, path, dir: false });

describe("QuickOpen", () => {
  afterEach(() => {
    api.codeFilesWalk.mockReset();
  });

  it("lists the files the backend walk returns, deep ones included", async () => {
    api.codeFilesWalk.mockResolvedValue({ files: [file("README.md"), file("src/a/b/c.ts")], truncated: false });
    render(<QuickOpen onPick={vi.fn()} onClose={vi.fn()} />);
    expect(await screen.findByText("src/a/b/c.ts")).toBeInTheDocument();
    expect(screen.queryByText(/^Showing the first/)).toBeNull();
    expect(api.codeFilesWalk.mock.calls).toEqual([[]]);
  });

  it("says the list was cut short when the walk hit its cap", async () => {
    api.codeFilesWalk.mockResolvedValue({ files: [file("a.rs"), file("b.rs")], truncated: true });
    render(<QuickOpen onPick={vi.fn()} onClose={vi.fn()} />);
    expect(await screen.findByText("Showing the first 2 files.")).toBeInTheDocument();
  });

  it("writes the capped count with a thousands separator", () => {
    expect(quickOpenCappedNote(5000)).toBe("Showing the first 5,000 files.");
  });
});
