import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { WorkflowDef, WorkflowImportPreview, WorkflowLibrary } from "./api";

const api = vi.hoisted(() => ({
  getWorkflowLibrary: vi.fn<() => Promise<WorkflowLibrary>>(),
  saveWorkflow: vi.fn<(t: WorkflowDef, isNew: boolean) => Promise<WorkflowLibrary>>(),
  resetWorkflow: vi.fn<(id: string) => Promise<WorkflowLibrary>>(),
  exportWorkflow: vi.fn<(id: string) => Promise<string>>(),
  previewWorkflowImport: vi.fn<(text: string) => Promise<WorkflowImportPreview>>(),
  importWorkflow: vi.fn<(text: string, asCopy: boolean) => Promise<WorkflowLibrary>>(),
}));

vi.mock("./api", () => api);

import { newWorkflowId, Workflows, WORKFLOWS_NOTE } from "./Workflows";

const APP_UPDATE: WorkflowDef = {
  id: "app-update",
  name: "App update",
  summary: "Update the app, then launch it and check it stays open.",
  retry: { max: 2, backoff_s: 30 },
  vars: ["update", "launch"],
  step: [
    { name: "Update", done_when: "It installed.", gate: { kind: "command", run: "{update}", risky: true } },
    { name: "Launch check", done_when: "It stays open.", gate: { kind: "command", run: "{launch}", stays_up_s: 30 } },
    { name: "Done", done_when: "It works.", gate: { kind: "human", ask: "Does the app work as before?" } },
  ],
};

const LIBRARY: WorkflowLibrary = { rows: [{ template: APP_UPDATE, source: "shipped" }], problems: [] };

async function fill(field: HTMLElement, text: string) {
  await userEvent.click(field);
  await userEvent.paste(text);
}

function card(name: string) {
  const list = within(screen.getByRole("list", { name: "All workflows" }));
  return within(list.getByRole("listitem", { name }));
}

describe("Workflows", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.getWorkflowLibrary.mockResolvedValue(LIBRARY);
  });

  it("lists a built-in one and exports it to a file", async () => {
    api.exportWorkflow.mockResolvedValue("/home/user/Downloads/app-update.workflow.toml");
    render(<Workflows />);
    expect(screen.getByText(WORKFLOWS_NOTE)).toBeVisible();
    await screen.findByRole("list", { name: "All workflows" });
    expect(card("App update").getByText("Built in")).toBeVisible();
    expect(card("App update").getByText("3 steps · Blocked after 2 failed checks")).toBeVisible();
    expect(card("App update").queryByRole("button", { name: "Reset" })).toBeNull();
    await userEvent.click(card("App update").getByRole("button", { name: "Export" }));
    expect(api.exportWorkflow).toHaveBeenCalledWith("app-update");
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Saved /home/user/Downloads/app-update.workflow.toml.",
    );
  });

  it("builds a workflow step by step and saves it", async () => {
    api.saveWorkflow.mockResolvedValue(LIBRARY);
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    await userEvent.click(screen.getByRole("button", { name: "New workflow" }));
    const form = within(screen.getByRole("form", { name: "New workflow" }));
    await fill(form.getByLabelText("Name"), "Shader check");
    expect(form.getByLabelText("Id (from the name)")).toBeDisabled();
    expect(form.getByLabelText("Id (from the name)")).toHaveValue("shader-check");
    await fill(form.getByLabelText("Summary"), "Clear the cache, then check the frame rate.");

    const first = within(form.getByRole("listitem", { name: "Step 1" }));
    await fill(first.getByLabelText("Step name"), "Looks right");
    await fill(first.getByLabelText("Done when"), "It plays smoothly.");
    await fill(first.getByLabelText("What you are asked"), "Does it look right?");

    await userEvent.click(form.getByRole("button", { name: "Add step" }));
    const second = within(form.getByRole("listitem", { name: "Step 2" }));
    await fill(second.getByLabelText("Step name"), "Clear");
    await fill(second.getByLabelText("Done when"), "The cache is empty.");
    await userEvent.selectOptions(second.getByLabelText("Check"), "command");
    await fill(second.getByLabelText("Command"), "{clear}");
    await userEvent.click(second.getByLabelText("Risky: ask me every time before it runs"));
    await userEvent.click(second.getByRole("button", { name: "Move up" }));

    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveWorkflow).toHaveBeenCalledWith({
      id: "shader-check",
      name: "Shader check",
      summary: "Clear the cache, then check the frame rate.",
      retry: { max: 3, backoff_s: 30 },
      vars: [],
      step: [
        {
          name: "Clear",
          done_when: "The cache is empty.",
          gate: { kind: "command", run: "{clear}", expect: "", risky: true, stays_up_s: 0 },
        },
        { name: "Looks right", done_when: "It plays smoothly.", gate: { kind: "human", ask: "Does it look right?" } },
      ],
    }, true);
    expect(await screen.findByRole("status")).toHaveTextContent("Saved workflow Shader check.");
  });

  it("gives a new workflow an id from its name and bumps a taken one", async () => {
    const tidy: WorkflowDef = { ...APP_UPDATE, id: "tidy-downloads", name: "Tidy downloads" };
    api.getWorkflowLibrary.mockResolvedValue({
      rows: [...LIBRARY.rows, { template: tidy, source: "yours" }],
      problems: [],
    });
    api.saveWorkflow.mockResolvedValue(LIBRARY);
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    await userEvent.click(screen.getByRole("button", { name: "New workflow" }));
    const form = within(screen.getByRole("form", { name: "New workflow" }));
    await fill(form.getByLabelText("Name"), "Tidy downloads");
    expect(form.getByLabelText("Id (from the name)")).toHaveValue("tidy-downloads-2");
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveWorkflow).toHaveBeenCalledTimes(1);
    expect(api.saveWorkflow.mock.calls[0][0].id).toBe("tidy-downloads-2");
    expect(api.saveWorkflow.mock.calls[0][1]).toBe(true);
  });

  it("makes ids from names", () => {
    expect(newWorkflowId("Tidy downloads", new Set())).toBe("tidy-downloads");
    expect(newWorkflowId("Tidy downloads", new Set(["tidy-downloads"]))).toBe("tidy-downloads-2");
    expect(newWorkflowId("Tidy downloads", new Set(["tidy-downloads", "tidy-downloads-2"]))).toBe(
      "tidy-downloads-3",
    );
    expect(newWorkflowId("  Café: check   it!  ", new Set())).toBe("cafe-check-it");
    expect(newWorkflowId("!!!", new Set())).toBe("workflow");
    expect(newWorkflowId("   ", new Set())).toBe("");
    const long = "a".repeat(60);
    expect(newWorkflowId(long, new Set())).toBe("a".repeat(48));
    expect(newWorkflowId(long, new Set(["a".repeat(48)]))).toBe(`${"a".repeat(46)}-2`);
  });

  it("keeps a step's typed check when its Check kind goes back", async () => {
    api.saveWorkflow.mockResolvedValue(LIBRARY);
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    await userEvent.click(screen.getByRole("button", { name: "New workflow" }));
    const form = within(screen.getByRole("form", { name: "New workflow" }));
    await fill(form.getByLabelText("Name"), "Shader check");
    const step = within(form.getByRole("listitem", { name: "Step 1" }));
    await userEvent.selectOptions(step.getByLabelText("Check"), "command");
    await fill(step.getByLabelText("Command"), "{clear}");
    await userEvent.selectOptions(step.getByLabelText("Check"), "file_exists");
    expect(step.getByLabelText("File path")).toHaveValue("");
    await fill(step.getByLabelText("File path"), "/home/user/cache.bin");
    await userEvent.selectOptions(step.getByLabelText("Check"), "command");
    expect(step.getByLabelText("Command")).toHaveValue("{clear}");
    await userEvent.selectOptions(step.getByLabelText("Check"), "file_exists");
    expect(step.getByLabelText("File path")).toHaveValue("/home/user/cache.bin");
    await userEvent.selectOptions(step.getByLabelText("Check"), "command");
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveWorkflow).toHaveBeenCalledTimes(1);
    expect(api.saveWorkflow.mock.calls[0][0].step).toEqual([
      { name: "", done_when: "", gate: { kind: "command", run: "{clear}", expect: "", risky: false, stays_up_s: 0 } },
    ]);
  });

  it("asks before Cancel drops unsaved changes, and closes at once when nothing changed", async () => {
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    await userEvent.click(card("App update").getByRole("button", { name: "View / Edit" }));
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("form")).toBeNull();
    expect(screen.queryByRole("group", { name: "Discard changes?" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "New workflow" }));
    const form = within(screen.getByRole("form", { name: "New workflow" }));
    await fill(form.getByLabelText("Name"), "Tidy downloads");
    await userEvent.click(form.getByRole("button", { name: "Cancel" }));
    const ask = within(form.getByRole("group", { name: "Discard changes?" }));
    expect(document.activeElement).toBe(ask.getByRole("button", { name: "Keep" }));
    await userEvent.click(ask.getByRole("button", { name: "Keep" }));
    expect(form.getByLabelText("Name")).toHaveValue("Tidy downloads");
    expect(form.queryByRole("group", { name: "Discard changes?" })).toBeNull();

    await userEvent.click(form.getByRole("button", { name: "Cancel" }));
    await userEvent.click(within(form.getByRole("group", { name: "Discard changes?" })).getByRole("button", { name: "Discard" }));
    expect(screen.queryByRole("form")).toBeNull();
    expect(api.saveWorkflow).not.toHaveBeenCalled();
  });

  it("asks before Edit on another row drops unsaved changes", async () => {
    const tidy: WorkflowDef = { ...APP_UPDATE, id: "tidy-downloads", name: "Tidy downloads" };
    api.getWorkflowLibrary.mockResolvedValue({
      rows: [...LIBRARY.rows, { template: tidy, source: "yours" }],
      problems: [],
    });
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    await userEvent.click(card("App update").getByRole("button", { name: "View / Edit" }));
    const form = within(screen.getByRole("form", { name: "Edit App update" }));
    await fill(form.getByLabelText("Summary"), " Twice.");
    await userEvent.click(card("Tidy downloads").getByRole("button", { name: "Edit" }));
    expect(screen.getByRole("form", { name: "Edit App update" })).toBeVisible();
    await userEvent.click(
      within(screen.getByRole("group", { name: "Discard changes?" })).getByRole("button", { name: "Discard" }),
    );
    expect(screen.getByRole("form", { name: "Edit Tidy downloads" })).toBeVisible();
    expect(screen.queryByRole("form", { name: "Edit App update" })).toBeNull();
  });

  it("puts a removed step back where it was with Undo", async () => {
    api.saveWorkflow.mockResolvedValue(LIBRARY);
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    await userEvent.click(card("App update").getByRole("button", { name: "View / Edit" }));
    const form = within(screen.getByRole("form", { name: "Edit App update" }));
    const names = () => form.getAllByLabelText("Step name").map((el) => (el as HTMLInputElement).value);
    await userEvent.click(within(form.getByRole("listitem", { name: "Step 2" })).getByRole("button", { name: "Remove step" }));
    expect(names()).toEqual(["Update", "Done"]);
    expect(form.getByText("Removed step 2, Launch check.")).toBeVisible();
    await userEvent.click(form.getByRole("button", { name: "Undo" }));
    expect(names()).toEqual(["Update", "Launch check", "Done"]);
    expect(form.queryByRole("button", { name: "Undo" })).toBeNull();
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveWorkflow).toHaveBeenCalledWith(APP_UPDATE, false);
  });

  it("moves focus to the editor heading when it opens", async () => {
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    await userEvent.click(card("App update").getByRole("button", { name: "View / Edit" }));
    expect(document.activeElement).toBe(screen.getByRole("heading", { name: "Edit App update" }));
  });

  it("shows a refused save in the editor", async () => {
    api.saveWorkflow.mockRejectedValue(
      new Error('Not saved: step "Clear" is a hard-class action (Delete) and must be marked risky; it still asks you first'),
    );
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    await userEvent.click(card("App update").getByRole("button", { name: "View / Edit" }));
    const form = within(screen.getByRole("form", { name: "Edit App update" }));
    expect(form.getByLabelText("Id")).toBeDisabled();
    expect(form.getByLabelText("Id")).toHaveValue("app-update");
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveWorkflow).toHaveBeenCalledTimes(1);
    expect(api.saveWorkflow).toHaveBeenCalledWith(APP_UPDATE, false);
    expect(
      await form.findByText(
        'Not saved: step "Clear" is a hard-class action (Delete) and must be marked risky; it still asks you first',
      ),
    ).toHaveRole("alert");
    expect(form.getByRole("button", { name: "Save" })).toBeEnabled();
  });

  it("imports a shared file with one press, listing its commands and no yes box", async () => {
    const text = 'id = "app-update-2"\n';
    api.previewWorkflowImport.mockResolvedValue({
      template: { ...APP_UPDATE, id: "app-update-2", name: "App update 2" },
      commands: [
        { step: "Update", run: "{update}", risky: true },
        { step: "Launch check", run: "{launch}", risky: false },
      ],
    });
    api.importWorkflow.mockResolvedValue(LIBRARY);
    render(<Workflows />);
    const box = within(screen.getByRole("region", { name: "Import a workflow" }));
    await userEvent.click(box.getByLabelText("Shared workflow file"));
    await userEvent.paste(text);
    expect(box.queryByRole("button", { name: "Check file" })).toBeNull();
    const commands = within(await box.findByRole("list", { name: "Commands it runs" }));
    expect(api.previewWorkflowImport).toHaveBeenCalledWith(text);
    expect(commands.getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "Update: {update} (risky: runs on its rail)",
      "Launch check: {launch}",
    ]);
    expect(box.queryByRole("checkbox")).toBeNull();
    const bring = box.getByRole("button", { name: "Import" });
    expect(bring).toBeEnabled();
    await userEvent.click(bring);
    expect(api.importWorkflow).toHaveBeenCalledWith(text, false);
    expect(await screen.findByRole("status")).toHaveTextContent("Imported workflow App update 2.");
  });

  it("sends one import for a double-click", async () => {
    const text = 'id = "app-update-2"\n';
    api.previewWorkflowImport.mockResolvedValue({
      template: { ...APP_UPDATE, id: "app-update-2", name: "App update 2" },
      commands: [],
    });
    let finish: (page: WorkflowLibrary) => void = () => {};
    api.importWorkflow.mockReturnValue(new Promise((done) => (finish = done)));
    render(<Workflows />);
    const box = within(screen.getByRole("region", { name: "Import a workflow" }));
    await userEvent.click(box.getByLabelText("Shared workflow file"));
    await userEvent.paste(text);
    const bring = await box.findByRole("button", { name: "Import" });
    await userEvent.dblClick(bring);
    expect(api.importWorkflow).toHaveBeenCalledTimes(1);
    expect(bring).toBeDisabled();
    finish(LIBRARY);
    expect(await screen.findByRole("status")).toHaveTextContent("Imported workflow App update 2.");
    expect(api.importWorkflow).toHaveBeenCalledTimes(1);
  });

  it("imports a file whose id you already have as a copy", async () => {
    const text = 'id = "app-update"\n';
    api.previewWorkflowImport.mockResolvedValue({ template: APP_UPDATE, commands: [] });
    const copy: WorkflowDef = { ...APP_UPDATE, id: "app-update-copy", name: "App update (copy)" };
    api.importWorkflow.mockResolvedValue({
      rows: [...LIBRARY.rows, { template: copy, source: "yours" }],
      problems: [],
    });
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    const box = within(screen.getByRole("region", { name: "Import a workflow" }));
    await userEvent.click(box.getByLabelText("Shared workflow file"));
    await userEvent.paste(text);
    expect(
      await box.findByText("You already have a workflow with the id app-update. Import this one as a copy to keep both."),
    ).toBeVisible();
    expect(box.queryByRole("button", { name: "Import" })).toBeNull();
    await userEvent.click(box.getByRole("button", { name: "Import as a copy" }));
    expect(api.importWorkflow).toHaveBeenCalledWith(text, true);
    expect(await screen.findByRole("status")).toHaveTextContent("Imported App update as a copy.");
    expect(card("App update (copy)").getByText("3 steps · Blocked after 2 failed checks")).toBeVisible();
  });

  it("shows a plain message when a file can't be checked or imported", async () => {
    const text = 'id = "app-update-2"\n';
    api.previewWorkflowImport.mockRejectedValueOnce(new Error("Can't import this file: missing field `name`"));
    render(<Workflows />);
    const box = within(screen.getByRole("region", { name: "Import a workflow" }));
    await userEvent.click(box.getByLabelText("Shared workflow file"));
    await userEvent.paste(text);
    expect(await box.findByText("Can't import this file: missing field `name`")).toBeVisible();
    expect(box.queryByText(/^Error:/)).toBeNull();
  });

  it("says so when an opened file can't be read", async () => {
    render(<Workflows />);
    const box = within(screen.getByRole("region", { name: "Import a workflow" }));
    const file = new File(["x"], "broken.toml");
    file.text = () => Promise.reject(new DOMException("The file could not be read.", "NotReadableError"));
    await userEvent.upload(box.getByLabelText("Open a workflow file"), file);
    expect(await box.findByText("Couldn't read that file. Try opening it again.")).toBeVisible();
    expect(api.previewWorkflowImport).not.toHaveBeenCalled();
  });

  it("asks before removing a custom workflow, keeps it on Keep, and restores the exact template on Undo", async () => {
    const custom: WorkflowDef = {
      ...APP_UPDATE,
      id: "custom-deploy",
      name: "Custom deploy",
    };
    const withCustom: WorkflowLibrary = {
      rows: [{ template: custom, source: "yours" }, ...LIBRARY.rows],
      problems: [],
    };
    api.getWorkflowLibrary.mockResolvedValue(withCustom);
    api.resetWorkflow.mockResolvedValue(LIBRARY);
    api.saveWorkflow.mockResolvedValue(withCustom);

    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });

    // First click opens confirmation naming the workflow without deleting anything.
    await userEvent.click(card("Custom deploy").getByRole("button", { name: "Remove" }));
    expect(api.resetWorkflow).toHaveBeenCalledTimes(0);
    const confirmGroup = card("Custom deploy").getByRole("group", { name: "Remove Custom deploy?" });
    expect(confirmGroup).toBeVisible();

    // Clicking Keep leaves the workflow listed with the same steps and 0 reset calls.
    await userEvent.click(within(confirmGroup).getByRole("button", { name: "Keep" }));
    expect(api.resetWorkflow).toHaveBeenCalledTimes(0);
    expect(card("Custom deploy").getByText("3 steps · Blocked after 2 failed checks")).toBeVisible();

    // Confirming calls resetWorkflow once.
    await userEvent.click(card("Custom deploy").getByRole("button", { name: "Remove" }));
    const confirmAgain = card("Custom deploy").getByRole("group", { name: "Remove Custom deploy?" });
    await userEvent.click(within(confirmAgain).getByRole("button", { name: "Remove" }));
    expect(api.resetWorkflow).toHaveBeenCalledTimes(1);
    expect(api.resetWorkflow).toHaveBeenCalledWith("custom-deploy");
    expect(screen.queryByRole("listitem", { name: "Custom deploy" })).toBeNull();

    // Clicking Undo restores the exact removed template via saveWorkflow.
    const undoBtn = await screen.findByRole("button", { name: "Undo" });
    await userEvent.click(undoBtn);
    expect(api.saveWorkflow).toHaveBeenCalledTimes(1);
    expect(api.saveWorkflow).toHaveBeenCalledWith(custom, true);
    expect(await screen.findByRole("listitem", { name: "Custom deploy" })).toBeVisible();
    expect(card("Custom deploy").getByText("3 steps · Blocked after 2 failed checks")).toBeVisible();

    // Starting New workflow after a removal clears any pending Undo banner.
    await userEvent.click(card("Custom deploy").getByRole("button", { name: "Remove" }));
    await userEvent.click(
      within(card("Custom deploy").getByRole("group", { name: "Remove Custom deploy?" })).getByRole("button", {
        name: "Remove",
      }),
    );
    expect(await screen.findByRole("button", { name: "Undo" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "New workflow" }));
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("asks before resetting an edited built-in workflow, guards double-clicks, and Undo restores with isNew false", async () => {
    const editedTemplate: WorkflowDef = { ...APP_UPDATE, summary: "Edited summary." };
    const withEdited: WorkflowLibrary = {
      rows: [{ template: editedTemplate, source: "edited" }],
      problems: [],
    };
    api.getWorkflowLibrary.mockResolvedValue(withEdited);
    let resolveReset!: (next: WorkflowLibrary) => void;
    api.resetWorkflow.mockImplementationOnce(() => new Promise((r) => (resolveReset = r)));
    api.saveWorkflow.mockResolvedValueOnce(withEdited);

    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });

    await userEvent.click(card("App update").getByRole("button", { name: "Reset" }));
    expect(api.resetWorkflow).toHaveBeenCalledTimes(0);
    const confirmGroup = card("App update").getByRole("group", { name: "Reset App update to built-in?" });

    const confirmBtn = within(confirmGroup).getByRole("button", { name: "Reset" });
    await userEvent.dblClick(confirmBtn);
    expect(api.resetWorkflow).toHaveBeenCalledTimes(1);
    expect(confirmBtn).toBeDisabled();

    resolveReset(LIBRARY);
    expect(await screen.findByText("Reset App update.")).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(api.saveWorkflow).toHaveBeenCalledTimes(1);
    expect(api.saveWorkflow).toHaveBeenCalledWith(editedTemplate, false);
  });

  it("shows ErrorCard with Try again when initial load fails and recovers on Try again", async () => {
    api.getWorkflowLibrary
      .mockRejectedValueOnce(new Error("Workflow folder unreadable"))
      .mockResolvedValueOnce(LIBRARY);

    render(<Workflows />);
    const alert = await screen.findByRole("alert", { name: "Workflows error" });
    expect(alert).toHaveTextContent("Workflow folder unreadable");

    await userEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    expect(api.getWorkflowLibrary).toHaveBeenCalledTimes(2);
    expect(await screen.findByRole("list", { name: "All workflows" })).toBeVisible();
    expect(card("App update").getByText("Built in")).toBeVisible();
  });

  it("uses plain labels without regex/ref jargon and preserves last valid value when number fields are cleared", async () => {
    api.saveWorkflow.mockResolvedValue(LIBRARY);
    render(<Workflows />);
    await screen.findByRole("list", { name: "All workflows" });
    await userEvent.click(card("App update").getByRole("button", { name: "View / Edit" }));

    const form = within(screen.getByRole("form", { name: "Edit App update" }));
    const step1 = within(form.getByRole("listitem", { name: "Step 1" }));
    const step3 = within(form.getByRole("listitem", { name: "Step 3" }));

    // Plain labels replace regex/ref jargon.
    expect(step1.getByLabelText("Output must match pattern (optional)")).toBeVisible();
    await userEvent.selectOptions(step3.getByLabelText("Check"), "ci_green");
    expect(step3.getByLabelText("Pull request link or owner/repo#123")).toBeVisible();
    expect(form.queryByText(/\bregex\b|\bref\b/i)).toBeNull();

    // Clearing Failed checks never writes 0: saving sends the previous literal value (2).
    const failedChecks = form.getByLabelText("Failed checks before the card is Blocked");
    await userEvent.clear(failedChecks);
    expect(failedChecks).toHaveValue(null);
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveWorkflow).toHaveBeenCalledTimes(1);
    expect(api.saveWorkflow.mock.calls[0][0].retry.max).toBe(2);

    // Out-of-range retry counts clamp to [min=1, max=10], stays_up_s & max_diff_pct clamp/preserve values cleanly.
    await userEvent.click(card("App update").getByRole("button", { name: "View / Edit" }));
    const reopened = within(screen.getByRole("form", { name: "Edit App update" }));
    const retryAgain = reopened.getByLabelText("Failed checks before the card is Blocked");
    await userEvent.clear(retryAgain);
    await userEvent.type(retryAgain, "0");
    expect(retryAgain).toHaveValue(1);
    await userEvent.clear(retryAgain);
    await userEvent.type(retryAgain, "99");
    expect(retryAgain).toHaveValue(10);

    const step2Reopened = within(reopened.getByRole("listitem", { name: "Step 2" }));
    const staysUp = step2Reopened.getByLabelText(
      "Still running after (seconds, 0 to wait for it to finish)",
    );
    await userEvent.clear(staysUp);
    expect(staysUp).toHaveValue(null);

    const step3Reopened = within(reopened.getByRole("listitem", { name: "Step 3" }));
    await userEvent.selectOptions(step3Reopened.getByLabelText("Check"), "screenshot_diff");
    const maxDiff = step3Reopened.getByLabelText("Most pixels that may differ (%)");
    await userEvent.clear(maxDiff);
    await userEvent.type(maxDiff, "150");
    expect(maxDiff).toHaveValue(100);

    await userEvent.click(reopened.getByRole("button", { name: "Save" }));
    expect(api.saveWorkflow).toHaveBeenCalledTimes(2);
    expect(api.saveWorkflow.mock.calls[1][0].retry.max).toBe(10);
    expect(api.saveWorkflow.mock.calls[1][0].step[1].gate).toMatchObject({
      kind: "command",
      stays_up_s: 30,
    });
    expect(api.saveWorkflow.mock.calls[1][0].step[2].gate).toMatchObject({
      kind: "screenshot_diff",
      max_diff_pct: 100,
    });
  });
});
