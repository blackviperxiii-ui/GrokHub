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

import { WorkflowPicker, addCard, type WorkflowPick } from "./WorkflowPicker";

function page(...ids: string[]): BoardPage {
  return {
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
  it("adds a plain card when no workflow is picked", async () => {
    api.workboardAdd.mockResolvedValue(page("a", "b"));
    expect(await addCard(page("a"), "Fix it", "", null)).toEqual(page("a", "b"));
    expect(api.workflowAttach).not.toHaveBeenCalled();
  });

  it("attaches the picked workflow to the card it just added", async () => {
    api.workboardAdd.mockResolvedValue(page("a", "b"));
    api.getWorkboard.mockResolvedValue(page("a", "b"));
    const pick = { template: "default", vars: { test_command: "cargo test" } };
    await addCard(page("a"), "Fix it", "", pick);
    expect(api.workflowAttach).toHaveBeenCalledWith("b", "default", { test_command: "cargo test" });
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
});
