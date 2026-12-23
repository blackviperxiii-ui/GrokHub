import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Drafts, OnboardAct, OnboardReply } from "./onboardApi";

const mock = vi.hoisted(() => ({
  onboard: vi.fn<(act: OnboardAct) => Promise<OnboardReply | null>>(),
  connectorCatalog: vi.fn(),
  addCatalogConnector: vi.fn(),
  signInConnector: vi.fn(),
  getSkills: vi.fn(),
  setSkillOn: vi.fn(),
  getLocalAi: vi.fn(),
}));

vi.mock("./onboardApi", async (orig) => ({
  ...(await orig<typeof import("./onboardApi")>()),
  onboard: mock.onboard,
}));

vi.mock("./api", async (orig) => ({
  ...(await orig<typeof import("./api")>()),
  connectorCatalog: mock.connectorCatalog,
  addCatalogConnector: mock.addCatalogConnector,
  signInConnector: mock.signInConnector,
  getSkills: mock.getSkills,
  setSkillOn: mock.setSkillOn,
  getLocalAi: mock.getLocalAi,
}));

import { EMPTY_ANSWERS, OPEN_EVENT } from "./onboardApi";
import { FirstRunV2, TITLE } from "./FirstRunV2";
import { finishFirstRunV2, loadFirstRunV2, reopenFirstRunV2 } from "./firstRunV2Api";

const DONE: OnboardReply = {
  pending: false,
  stage: "done",
  step: "done",
  answers: EMPTY_ANSWERS,
  drafts: null,
  amr: true,
  openclaw: false,
  importSources: [],
  saved: null,
  note: null,
};

beforeEach(() => {
  localStorage.clear();
  reopenFirstRunV2();
  mock.onboard.mockReset().mockResolvedValue(DONE);
  mock.connectorCatalog.mockReset().mockResolvedValue({ rows: [], note: null });
  mock.getSkills.mockReset().mockResolvedValue({ rows: [] });
  mock.getLocalAi.mockReset().mockResolvedValue({
    status: { tier: "", model: "", state: "Not set up", reason: "", tokS: "", memory: "" },
    picker: { models: [], onThisPc: [], selected: "" },
    engine: { state: "missing", version: "", sizeLabel: "", hint: "", button: "", progress: null, error: null },
  } as never);
});

describe("FirstRunV2", () => {
  it("waits while Get to know you is still pending", async () => {
    mock.onboard.mockResolvedValue({ ...DONE, pending: true, stage: "pending", step: "welcome" });
    render(<FirstRunV2 after onAsk={() => {}} />);
    await waitFor(() => expect(mock.onboard).toHaveBeenCalled());
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("opens on Connect apps and does not offer a Simple or Advanced layout", async () => {
    render(<FirstRunV2 after onAsk={() => {}} />);
    expect(await screen.findByRole("dialog", { name: "Connect apps" })).toBeInTheDocument();
    expect(TITLE).toContain("Nyx Agent");
    expect(screen.queryByRole("button", { name: "Simple" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Advanced" })).not.toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Layout" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Next" })).toHaveClass("cta");
    expect(screen.getByRole("button", { name: "Skip setup" })).not.toHaveClass("cta");
  });

  it("names the current navigation in the quick tour", async () => {
    saveAt("tour");
    render(<FirstRunV2 after onAsk={() => {}} />);
    const tour = await screen.findByRole("dialog", { name: "Quick tour" });
    expect(tour).toHaveTextContent("The left rail opens Home, Chat, Pulse and more.");
    expect(tour).not.toHaveTextContent("Chat, Code, Pulse");
  });

  it("first task sends the prompt and finishes", async () => {
    const ask = vi.fn();
    saveAt("task");
    render(<FirstRunV2 after onAsk={ask} />);
    await userEvent.click(await screen.findByRole("button", { name: "Tour this app" }));
    expect(ask).toHaveBeenCalledWith(
      expect.stringContaining("Walk me through this app"),
    );
    expect(loadFirstRunV2().stage).toBe("done");
  });

  it("Settings reopen event brings the wizard back", async () => {
    finishFirstRunV2(false);
    render(<FirstRunV2 after onAsk={() => {}} />);
    expect(screen.queryByRole("dialog")).toBeNull();
    window.dispatchEvent(new CustomEvent(OPEN_EVENT, { detail: { firstRunV2: true } }));
    expect(await screen.findByRole("dialog", { name: "Connect apps" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Simple" })).not.toBeInTheDocument();
  });

  it("Add notes saves the merged drafts and shows a non-error confirmation", async () => {
    const base: Drafts = {
      user: "# User\n",
      soul: "# Soul\n",
      memory: "# Memory\n",
      rows: [],
    };
    const merged: Drafts = { ...base, user: "# User\n\n## From Cursor\n\nLikes tea.\n" };
    mock.onboard.mockImplementation(async (act) => {
      if (act.act === "view") {
        return { ...DONE, importSources: [{ id: "cursor", label: "Cursor" }] };
      }
      if (act.act === "draft") return { ...DONE, drafts: base };
      if (act.act === "openclaw") return { ...DONE, drafts: merged };
      if (act.act === "save") {
        return {
          ...DONE,
          saved: { files: ["USER.md"], skipped: [], rows: 0, amr: false },
        };
      }
      return DONE;
    });
    saveAt("import");
    render(<FirstRunV2 after onAsk={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Add notes" }));
    await waitFor(() =>
      expect(mock.onboard).toHaveBeenCalledWith({ act: "save", drafts: merged }),
    );
    const line = await screen.findByText("Saved notes from Cursor.");
    expect(line).toHaveClass("note");
    expect(line).not.toHaveClass("warn");
    expect(line).toHaveAttribute("role", "status");
  });
});

function saveAt(step: "task" | "import" | "tour") {
  localStorage.setItem("shell.firstRunV2", JSON.stringify({ stage: "pending", step }));
}
