import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogRow, ConnectorRow, ConnectorsChanged } from "./api";
import type { FirstRunV2Step } from "./firstRunV2Api";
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

const LOCAL_AI = {
  status: { tier: "", model: "", state: "Not set up", reason: "", tokS: "", memory: "" },
  picker: { models: [], onThisPc: [], selected: "" },
  engine: { state: "missing", version: "", sizeLabel: "", hint: "", button: "", progress: null, error: null },
};

const LINEAR: CatalogRow = {
  id: "linear",
  name: "Linear",
  publisher: "Linear",
  category: "work",
  description: "Issues",
  auth: "oauth",
  keyHint: "",
  target: "",
  installed: false,
  source: "",
  permissions: "",
  tools: [],
};

function linearRow(over: Partial<ConnectorRow> = {}): ConnectorsChanged {
  return {
    status: "Added Linear. Sign in to finish",
    rows: [
      {
        name: "linear",
        status: "not checked",
        tools: 0,
        error: "",
        detail: "",
        account: "",
        needsSignIn: true,
        tokenSignIn: false,
        browserSignIn: true,
        keyHint: null,
        canDisconnect: true,
        enabled: true,
        toolRows: [],
        ...over,
      },
    ],
  };
}

/** A promise the test settles by hand, for what shows while a call is still running. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

afterEach(() => {
  vi.restoreAllMocks();
});

beforeEach(() => {
  localStorage.clear();
  reopenFirstRunV2();
  mock.onboard.mockReset().mockResolvedValue(DONE);
  mock.connectorCatalog.mockReset().mockResolvedValue({ rows: [], note: null });
  mock.getSkills.mockReset().mockResolvedValue({ rows: [] });
  mock.getLocalAi.mockReset().mockResolvedValue(LOCAL_AI);
  mock.addCatalogConnector.mockReset().mockResolvedValue(linearRow());
  mock.signInConnector.mockReset().mockResolvedValue(linearRow({ status: "connected" }));
  mock.setSkillOn.mockReset().mockResolvedValue({ rows: [] });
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

  it("Connect apps offers Try again when the catalog fails, then lists the apps", async () => {
    mock.connectorCatalog.mockRejectedValueOnce(new Error("The catalog did not answer."));
    mock.connectorCatalog.mockResolvedValue({ rows: [LINEAR], note: null });
    render(<FirstRunV2 after onAsk={() => {}} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("The catalog did not answer.");
    expect(screen.queryByText("Loading catalog…")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Linear")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    expect(screen.getByRole("dialog", { name: "Connect apps" })).toHaveFocus();
  });

  it("Pick skills offers Try again when the skills fail to load", async () => {
    mock.getSkills.mockRejectedValueOnce(new Error("Could not read skills."));
    mock.getSkills.mockResolvedValue({
      rows: [{ name: "tdd", description: "Test first", trigger: "", on: false }],
    });
    saveAt("skills");
    render(<FirstRunV2 after onAsk={() => {}} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not read skills.");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("tdd")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("Local model stops saying it is checking when the check fails, and Try again reads it", async () => {
    mock.getLocalAi.mockRejectedValueOnce(new Error("Could not read this PC."));
    saveAt("local");
    render(<FirstRunV2 after onAsk={() => {}} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not read this PC.");
    expect(screen.queryByText("Checking this PC…")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText(/This PC can run a local model/)).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("Import notes does not claim nothing was found when the look failed", async () => {
    saveAt("import");
    mock.onboard.mockResolvedValueOnce(null);
    mock.onboard.mockRejectedValueOnce(new Error("Could not look for notes."));
    mock.onboard.mockResolvedValue({ ...DONE, importSources: [{ id: "cursor", label: "Cursor" }] });
    render(<FirstRunV2 after onAsk={() => {}} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Could not look for notes.");
    expect(screen.queryByText(/No importable workspace found/)).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("button", { name: "Add notes" })).toBeInTheDocument();
  });

  it("an error stays on the step it came from", async () => {
    mock.connectorCatalog.mockRejectedValueOnce(new Error("The catalog did not answer."));
    render(<FirstRunV2 after onAsk={() => {}} />);
    await screen.findByRole("alert");
    await userEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(await screen.findByRole("dialog", { name: "Pick skills" })).toBeInTheDocument();
    expect(screen.queryByText("The catalog did not answer.")).toBeNull();
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  });

  it("a load that fails after the user moved on shows nothing on the next step", async () => {
    const slow = deferred<never>();
    mock.connectorCatalog.mockReturnValueOnce(slow.promise);
    render(<FirstRunV2 after onAsk={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Next" }));
    await screen.findByRole("dialog", { name: "Pick skills" });
    await act(async () => slow.reject(new Error("The catalog did not answer.")));
    expect(screen.queryByText("The catalog did not answer.")).toBeNull();
  });

  it("a status line does not follow the user to the next step", async () => {
    const drafts: Drafts = { user: "", soul: "", memory: "", rows: [] };
    mock.onboard.mockResolvedValue({
      ...DONE,
      importSources: [{ id: "cursor", label: "Cursor" }],
      drafts,
      saved: { files: ["USER.md"], skipped: [], rows: 0, amr: false },
    });
    saveAt("import");
    render(<FirstRunV2 after onAsk={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Add notes" }));
    await screen.findByText("Saved notes from Cursor.");
    await userEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(await screen.findByRole("dialog", { name: "Quick tour" })).toBeInTheDocument();
    expect(screen.queryByText("Saved notes from Cursor.")).toBeNull();
  });

  it.each([
    ["Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", "Press ⌘K for the palette"],
    ["Mozilla/5.0 (Windows NT 10.0; Win64; x64)", "Press Ctrl+K for the palette"],
  ])("the tour names the palette shortcut for %s", async (agent, copy) => {
    vi.spyOn(navigator, "userAgent", "get").mockReturnValue(agent);
    saveAt("tour");
    render(<FirstRunV2 after onAsk={() => {}} />);
    expect(await screen.findByRole("dialog", { name: "Quick tour" })).toHaveTextContent(copy);
  });

  it("reopening on a step whose load failed loads it again", async () => {
    mock.connectorCatalog.mockRejectedValueOnce(new Error("The catalog did not answer."));
    mock.connectorCatalog.mockResolvedValue({ rows: [LINEAR], note: null });
    render(<FirstRunV2 after onAsk={() => {}} />);
    await screen.findByRole("alert");
    act(() => {
      window.dispatchEvent(new CustomEvent(OPEN_EVENT, { detail: { firstRunV2: true } }));
    });
    expect(await screen.findByText("Linear")).toBeInTheDocument();
  });

  it("says why a sign-in did not work, and lets the user add the app again", async () => {
    mock.connectorCatalog.mockResolvedValue({ rows: [LINEAR], note: null });
    mock.signInConnector.mockRejectedValueOnce(new Error("The sign-in timed out."));
    mock.signInConnector.mockResolvedValueOnce(
      linearRow({ status: "error", error: "Linear turned the sign-in down." }),
    );
    render(<FirstRunV2 after onAsk={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Add" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("The sign-in timed out.");
    expect(screen.queryByRole("button", { name: "Connected" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(await screen.findByText("Linear turned the sign-in down.")).toHaveAttribute("role", "alert");

    await userEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(await screen.findByRole("button", { name: "Connected" })).toBeDisabled();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("turns the footer off while a sign-in waits, and says what it waits for", async () => {
    const signIn = deferred<ConnectorsChanged>();
    mock.connectorCatalog.mockResolvedValue({ rows: [LINEAR], note: null });
    mock.signInConnector.mockReturnValueOnce(signIn.promise);
    render(<FirstRunV2 after onAsk={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Add" }));
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Finish signing in to Linear in your browser",
    );
    expect(screen.getByRole("button", { name: "Skip setup" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Next" })).toBeDisabled();
    await act(async () => signIn.resolve(linearRow({ status: "connected" })));
    expect(screen.getByRole("button", { name: "Skip setup" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Next" })).toBeEnabled();
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("turns Back off while a skill is being saved", async () => {
    const save = deferred<{ rows: [] }>();
    mock.getSkills.mockResolvedValue({
      rows: [{ name: "tdd", description: "Test first", trigger: "", on: false }],
    });
    mock.setSkillOn.mockReturnValueOnce(save.promise);
    saveAt("skills");
    render(<FirstRunV2 after onAsk={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Off" }));
    expect(screen.getByRole("button", { name: "Back" })).toBeDisabled();
    await act(async () => save.resolve({ rows: [] }));
    expect(screen.getByRole("button", { name: "Back" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "On" })).toBeInTheDocument();
  });

  it("Esc still leaves while a sign-in waits, and its late failure stays out of a reopened window", async () => {
    const signIn = deferred<ConnectorsChanged>();
    mock.connectorCatalog.mockResolvedValue({ rows: [LINEAR], note: null });
    mock.signInConnector.mockReturnValueOnce(signIn.promise);
    render(<FirstRunV2 after onAsk={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "Add" }));
    await screen.findByRole("status");
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    act(() => {
      window.dispatchEvent(new CustomEvent(OPEN_EVENT, { detail: { firstRunV2: true } }));
    });
    expect(await screen.findByRole("button", { name: "Next" })).toBeEnabled();
    await act(async () => signIn.reject(new Error("The sign-in timed out.")));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("shows Open Local AI when the PC can run a local model and navigates cleanly", async () => {
    const openLocalAi = vi.fn();
    saveAt("local");
    render(<FirstRunV2 after onAsk={() => {}} onOpenLocalAi={openLocalAi} />);
    const openBtn = await screen.findByRole("button", { name: "Open Local AI" });
    await userEvent.click(openBtn);
    expect(openLocalAi).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(loadFirstRunV2().stage).toBe("skipped");
  });

  it("hides Open Local AI when the PC cannot run a local model", async () => {
    const openLocalAi = vi.fn();
    mock.getLocalAi.mockResolvedValue({
      ...LOCAL_AI,
      picker: { models: [{ id: "big", name: "Big", size: "40 GB", bucket: "wontFit" }], onThisPc: [], selected: "" },
      engine: { ...LOCAL_AI.engine, state: "unavailable" },
    });
    saveAt("local");
    render(<FirstRunV2 after onAsk={() => {}} onOpenLocalAi={openLocalAi} />);
    expect(
      await screen.findByText(/This PC does not look ready for an on-device model yet/),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open Local AI" })).toBeNull();
    expect(openLocalAi).not.toHaveBeenCalled();
  });

  it("hides Open Local AI when no navigation handler is provided", async () => {
    saveAt("local");
    render(<FirstRunV2 after onAsk={() => {}} />);
    expect(await screen.findByText(/This PC can run a local model/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Open Local AI" })).toBeNull();
  });
});

function saveAt(step: FirstRunV2Step) {
  localStorage.setItem("shell.firstRunV2", JSON.stringify({ stage: "pending", step }));
}
