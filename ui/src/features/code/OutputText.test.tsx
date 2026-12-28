import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { call } from "../../transport";
import { ToolNode } from "../trace-tree/TraceTree";
import { OutputChat } from "./locateApi";
import { OutputText } from "./OutputText";

const shell = vi.hoisted(() => ({ on: true }));
vi.mock("../../transport", async (original) => ({
  ...(await original<typeof import("../../transport")>()),
  call: vi.fn(),
  inShell: () => shell.on,
}));

const OUTPUT = "FAIL one\n  at src/app.ts:12:5\n  at src/util.ts:3\n";
const excerpt = { path: "src/app.ts", start: 11, lines: ["before", "const broken = 1;", "after"], total: 40 };

beforeEach(() => {
  shell.on = true;
  vi.mocked(call).mockReset().mockResolvedValue(excerpt);
});
afterEach(() => vi.clearAllMocks());

it("opens the lines around a place, then the file in the editor, with no question in between", async () => {
  const user = userEvent.setup();
  const { container } = render(<OutputText text={OUTPUT} conversationId="chat-1" />);
  expect(container.querySelector("pre")?.textContent).toBe(OUTPUT);
  expect(call).not.toHaveBeenCalled();

  const link = screen.getByRole("button", { name: "src/app.ts:12:5" });
  await user.click(link);
  expect(call).toHaveBeenLastCalledWith("code_file_range", {
    path: "src/app.ts",
    line: 12,
    conversationId: "chat-1",
  });
  expect(link).toHaveAttribute("aria-expanded", "true");
  const line = await screen.findByText(/const broken = 1;/);
  expect(line).toHaveAttribute("aria-current", "location");
  expect(line).toHaveTextContent("12const broken = 1;");

  await user.click(screen.getByRole("button", { name: "Open in editor" }));
  expect(call).toHaveBeenLastCalledWith("code_open_editor", {
    path: "src/app.ts",
    line: 12,
    column: 5,
    conversationId: "chat-1",
  });
  expect(call).toHaveBeenCalledTimes(2);

  await user.click(link);
  expect(screen.queryByText(/const broken/)).toBeNull();
});

it("says why a place or the editor didn't open", async () => {
  const user = userEvent.setup();
  render(<OutputText text={OUTPUT} conversationId="chat-1" />);
  vi.mocked(call).mockRejectedValueOnce("src/util.ts is not in this project any more.");
  await user.click(screen.getByRole("button", { name: "src/util.ts:3" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("src/util.ts is not in this project any more.");
  expect(screen.queryByRole("button", { name: "Open in editor" })).toBeNull();

  await user.click(screen.getByRole("button", { name: "src/app.ts:12:5" }));
  await screen.findByText(/const broken/);
  vi.mocked(call).mockRejectedValueOnce("No code editor was found.");
  await user.click(screen.getByRole("button", { name: "Open in editor" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("No code editor was found.");
});

it("says so when the file is shorter now", async () => {
  vi.mocked(call).mockResolvedValue({ ...excerpt, start: 1, total: 3 });
  render(<OutputText text={OUTPUT} conversationId="chat-1" />);
  await userEvent.click(screen.getByRole("button", { name: "src/app.ts:12:5" }));
  expect(await screen.findByText("The file changed since then. It now has 3 lines.")).toBeVisible();
});

it("links a tool card's output in the chat around it", async () => {
  render(
    <OutputChat value="chat-2">
      <ToolNode tool={{ kind: "tool", id: "t1", title: "edit_verify", status: "failed", detail: OUTPUT }} />
    </OutputChat>,
  );
  await userEvent.click(screen.getByRole("button", { name: /edit_verify/ }));
  await userEvent.click(screen.getByRole("button", { name: "src/util.ts:3" }));
  expect(call).toHaveBeenLastCalledWith("code_file_range", {
    path: "src/util.ts",
    line: 3,
    conversationId: "chat-2",
  });
});

it("stays plain text in a browser and outside a chat", () => {
  const view = render(<OutputText text={OUTPUT} />);
  expect(screen.queryByRole("button")).toBeNull();
  shell.on = false;
  view.rerender(<OutputText text={OUTPUT} conversationId="chat-1" />);
  expect(screen.queryByRole("button")).toBeNull();
});
