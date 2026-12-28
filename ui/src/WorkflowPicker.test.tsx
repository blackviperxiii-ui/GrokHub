import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BoardPage } from "./api";

const api = vi.hoisted(() => ({
  getWorkboard: vi.fn<() => Promise<BoardPage>>(),
  workboardAdd: vi.fn<(title: string, detail: string) => Promise<BoardPage>>(),
  workflowAttach: vi.fn(),
  workflowTemplates: vi.fn(),
}));
vi.mock("./api", () => api);

import { AttachFailed, WorkflowPicker, addCard, type WorkflowPick } from "./WorkflowPicker";

/** A board with `ids` in Todo; `added` is the card the add names. */
function page(added: string | null, ...ids: string[]): BoardPage {
  return {
    ...(added ? { added } : {}),
    columns: [{ lane: "todo", label: "Todo", cards: ids.map((id) => ({ id })) }],
    archived: [],
    stamp: ids.length,
    swept: null,
    queueNote: null,
  } as unknown as BoardPage;
}

beforeEach(() => {
  vi.clearAllMocks();
  api.workflowAttach.mockResolvedValue({});
});

describe("addCard", () => {
  const pick = { template: "default", vars: { test_command: "cargo test" } };

  it("adds a plain card when no workflow is picked", async () => {
    api.workboardAdd.mockResolvedValue(page("b", "a"));
    expect(await addCard("Fix it", "", null)).toEqual(page("b", "a"));
    expect(api.workflowAttach).not.toHaveBeenCalled();
  });

  it("attaches the workflow to the card the add names, not another new one", async () => {
    // "x" landed from another writer at the same moment; the add names "b".
    api.workboardAdd.mockResolvedValue(page("b", "a", "x", "b"));
    api.getWorkboard.mockResolvedValue(page(null, "a", "x", "b"));
    await addCard("Fix it", "", pick);
    expect(api.workboardAdd).toHaveBeenCalledTimes(1);
    expect(api.workflowAttach.mock.calls).toEqual([
      ["b", "default", { test_command: "cargo test" }],
    ]);
  });

  it("says the card was added when the attach fails, with its id to attach again", async () => {
    api.workboardAdd.mockResolvedValue(page("b", "a", "b"));
    api.workflowAttach.mockRejectedValue("The workflow file is busy.");
    const err = await addCard("Fix it", "", pick).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(AttachFailed);
    expect((err as AttachFailed).id).toBe("b");
    expect((err as AttachFailed).message).toBe(
      "Added the card, but its workflow didn't start: The workflow file is busy.",
    );
    expect(api.workboardAdd).toHaveBeenCalledTimes(1);
    expect(api.getWorkboard).not.toHaveBeenCalled();
  });
});

describe("WorkflowPicker", () => {
  function Harness({ onPick }: { onPick: (p: WorkflowPick) => void }) {
    const [pick, setPick] = useState<WorkflowPick>(null);
    return (
      <WorkflowPicker
        value={pick}
        onChange={(p) => {
          setPick(p);
          onPick(p);
        }}
      />
    );
  }

  it("lists the built-in workflows with none by default, and asks for their values", async () => {
    api.workflowTemplates.mockResolvedValue([
      { id: "default", name: "Plan, build, test, verify", summary: "", vars: ["test_command"], steps: [] },
      { id: "code-change", name: "Code change", summary: "", vars: [], steps: [] },
    ]);
    const onPick = vi.fn();
    render(<Harness onPick={onPick} />);
    expect(api.workflowTemplates).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Add a workflow" }));
    const select = await screen.findByRole("combobox", { name: "Workflow" });
    expect(select).toHaveValue("");
    await userEvent.selectOptions(select, "default");
    await userEvent.type(screen.getByRole("textbox", { name: "test command" }), "true");
    expect(onPick).toHaveBeenLastCalledWith({ template: "default", vars: { test_command: "true" } });
  });

  it("says why the list didn't load, and the button loads it on a second try", async () => {
    api.workflowTemplates.mockRejectedValueOnce(new Error("invoke failed: disk full\n    at save (src/api.ts:42:9)")).mockResolvedValueOnce([]);
    render(<Harness onPick={() => {}} />);
    await userEvent.click(screen.getByRole("button", { name: "Add a workflow" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/^disk full$/);
    await userEvent.click(screen.getByRole("button", { name: "Add a workflow" }));
    expect(await screen.findByRole("combobox", { name: "Workflow" })).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});
