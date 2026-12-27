import "@testing-library/jest-dom/vitest";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { CLEAR_FILTER, NO_MATCHING_TASKS } from "./features/team/taskLogFilter";
import type { AgentProfile, AgentTask, AgentTeam, PairedComputer, TeamPage } from "./teamApi";

const api = vi.hoisted(() => ({
  getTeam: vi.fn<() => Promise<TeamPage>>(),
  pairedComputers: vi.fn<() => Promise<PairedComputer[]>>(),
  saveAgent: vi.fn<(agent: AgentProfile, add: boolean) => Promise<TeamPage>>(),
  removeAgent: vi.fn<(id: string) => Promise<TeamPage>>(),
  saveTeam: vi.fn<(team: AgentTeam, add: boolean) => Promise<TeamPage>>(),
  removeTeam: vi.fn<(id: string) => Promise<TeamPage>>(),
  getAgentTasks: vi.fn<() => Promise<AgentTask[]>>(),
  clearAgentTasks: vi.fn<() => Promise<void>>(),
}));

vi.mock("./teamApi", () => api);

import {
  AGENTS_EMPTY,
  DISCARD_QUESTION,
  GONE_COMPUTER,
  idFor,
  KEPT_FOLDER,
  LEADS_TEAM,
  NO_COMPUTERS,
  OPEN_DEVICES,
  SHARE_LEGEND,
  SHARE_PAUSED,
  Team,
  TASKS_EMPTY,
  TEAM_LEDE,
  TEAM_RULE,
} from "./Team";

function agent(over: Partial<AgentProfile> = {}): AgentProfile {
  return {
    id: "writer",
    name: "Writer",
    kind: "role",
    access: "auto",
    about: "Drafts posts.\nShort ones.",
    desktop: false,
    share: false,
    ...over,
  };
}

const PAGE: TeamPage = {
  agents: [
    agent({ team: "desk", talks_to: ["planner"] }),
    agent({ id: "planner", name: "Planner", team: "desk" }),
  ],
  teams: [{ id: "desk", name: "Desk", lead: "planner" }],
  problem: null,
  tiers: ["workhorse"],
};

const EMPTY: TeamPage = { agents: [], teams: [], problem: null, tiers: [] };

async function card(name: string) {
  return within(await screen.findByRole("listitem", { name }));
}

beforeEach(() => {
  vi.clearAllMocks();
  api.getTeam.mockResolvedValue(PAGE);
  api.getAgentTasks.mockResolvedValue([]);
  api.pairedComputers.mockResolvedValue([]);
});

const LAPTOP: PairedComputer = { id: "laptop-1", name: "Laptop", lastSeen: 0 };
const TABLET: PairedComputer = { id: "tablet-2", name: "Tablet", lastSeen: 0 };
const LAPTOP_ROW = "Laptop · Paired, not used yet";
const TABLET_ROW = "Tablet · Paired, not used yet";

async function editWriter() {
  await userEvent.click((await card("Writer")).getByRole("button", { name: "Edit" }));
  return within(screen.getByRole("form", { name: "Edit Writer" }));
}

describe("sharing an agent with paired computers", () => {
  it("lists the paired computers and saves the ones ticked", async () => {
    api.pairedComputers.mockResolvedValue([LAPTOP, TABLET]);
    const shared = { ...PAGE.agents[0], share: true, share_with: ["laptop-1"] };
    api.saveAgent.mockResolvedValue({ ...PAGE, agents: [shared, PAGE.agents[1]] });
    render(<Team />);
    const form = await editWriter();
    expect(await form.findByRole("group", { name: SHARE_LEGEND })).toBeInTheDocument();
    expect(form.getByLabelText(TABLET_ROW)).not.toBeChecked();
    await userEvent.click(form.getByLabelText(LAPTOP_ROW));
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveAgent).toHaveBeenCalledWith(shared, false);
    expect(
      (await card("Writer")).getByText("Auto · Desk · shared with 1 computer"),
    ).toBeInTheDocument();
  });

  it("stops sharing when the last computer is unticked", async () => {
    const shared = agent({ share: true, share_with: ["laptop-1", "tablet-2"] });
    api.getTeam.mockResolvedValue({ ...PAGE, agents: [shared], teams: [] });
    api.pairedComputers.mockResolvedValue([LAPTOP, TABLET]);
    api.saveAgent.mockResolvedValue(PAGE);
    render(<Team />);
    expect((await card("Writer")).getByText("Auto · shared with 2 computers")).toBeInTheDocument();
    const form = await editWriter();
    await userEvent.click(await form.findByLabelText(LAPTOP_ROW));
    await userEvent.click(form.getByLabelText(TABLET_ROW));
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveAgent).toHaveBeenCalledWith({ ...shared, share: false, share_with: [] }, false);
  });

  it("keeps a computer that's no longer paired ticked until the person clears it", async () => {
    const shared = agent({ share: true, share_with: ["old-pc", "laptop-1"] });
    const page = { ...PAGE, agents: [shared], teams: [] };
    api.getTeam.mockResolvedValue(page);
    api.pairedComputers.mockResolvedValue([LAPTOP]);
    api.saveAgent.mockResolvedValue(page);
    render(<Team />);
    let form = await editWriter();
    expect(await form.findByLabelText(`${GONE_COMPUTER} · old-pc`)).toBeChecked();
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveAgent).toHaveBeenLastCalledWith(shared, false);
    form = await editWriter();
    await userEvent.click(await form.findByLabelText(`${GONE_COMPUTER} · old-pc`));
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveAgent).toHaveBeenLastCalledWith({ ...shared, share_with: ["laptop-1"] }, false);
  });

  it("tells two computers with one name apart by when they last called and their ids", async () => {
    const old = { id: "laptop-old-0001", name: "Laptop", lastSeen: 0 };
    const fresh = { id: "laptop-new-0002", name: "Laptop", lastSeen: Date.now() - 5 * 60_000 };
    api.pairedComputers.mockResolvedValue([old, fresh, TABLET]);
    api.saveAgent.mockResolvedValue(PAGE);
    render(<Team />);
    const form = await editWriter();
    expect(await form.findByLabelText("Laptop · Paired, not used yet · …d-0001")).not.toBeChecked();
    expect(form.getByLabelText(TABLET_ROW)).not.toBeChecked();
    await userEvent.click(form.getByLabelText("Laptop · Last used 5 min ago · …w-0002"));
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveAgent).toHaveBeenCalledWith(
      { ...PAGE.agents[0], share: true, share_with: ["laptop-new-0002"] },
      false,
    );
  });

  it("says when sharing is paused in the file, and a tick shares with just that computer", async () => {
    const held = agent({ share: false, share_with: ["laptop-1", "tablet-2"] });
    api.getTeam.mockResolvedValue({ ...PAGE, agents: [held], teams: [] });
    api.pairedComputers.mockResolvedValue([LAPTOP, TABLET]);
    api.saveAgent.mockResolvedValue(PAGE);
    render(<Team />);
    expect((await card("Writer")).getByText("Auto · sharing paused")).toBeInTheDocument();
    const form = await editWriter();
    expect(await form.findByText(SHARE_PAUSED)).toBeInTheDocument();
    expect(form.getByLabelText(LAPTOP_ROW)).not.toBeChecked();
    expect(form.getByLabelText(TABLET_ROW)).not.toBeChecked();
    await userEvent.click(form.getByLabelText(LAPTOP_ROW));
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveAgent).toHaveBeenCalledWith({ ...held, share: true, share_with: ["laptop-1"] }, false);
  });

  it("says where to pair a computer when none is paired", async () => {
    render(<Team />);
    const form = await editWriter();
    expect(await form.findByText(NO_COMPUTERS)).toBeInTheDocument();
  });

  it("hides the list where there's no hub to share from, and leaves sharing as it was", async () => {
    const shared = agent({ share: true, share_with: ["laptop-1"] });
    api.getTeam.mockResolvedValue({ ...PAGE, agents: [shared], teams: [] });
    api.pairedComputers.mockRejectedValue("unknown command team_computers");
    api.saveAgent.mockResolvedValue(PAGE);
    render(<Team />);
    const form = await editWriter();
    await userEvent.click(form.getByRole("button", { name: "Save" }));
    expect(api.saveAgent).toHaveBeenCalledWith(shared, false);
    expect(form.queryByRole("group", { name: SHARE_LEGEND })).toBeNull();
    expect(screen.queryByText("unknown command team_computers")).toBeNull();
  });
});

describe("idFor", () => {
  it("makes a file id from a name, unique against the ids in use", () => {
    expect(idFor("Café Bot!", [])).toBe("cafe-bot");
    expect(idFor("Café Bot!", ["cafe-bot", "cafe-bot-2"])).toBe("cafe-bot-3");
    expect(idFor("✨", [])).toBe("agent");
    expect(idFor(`${"a".repeat(35)} b`, [])).toBe("a".repeat(35));
  });
});

describe("Team", () => {
  it("renders the Agents heading and one-line helper lede", async () => {
    render(<Team />);
    expect(await screen.findByText(TEAM_LEDE)).toBeInTheDocument();
    const shell = document.querySelector("section.page-shell.team");
    expect(shell).toHaveAttribute("aria-label", "Agents");
    expect(within(shell as HTMLElement).getAllByRole("heading", { name: "Agents" })[0]).toBeInTheDocument();
  });

  it("shows each agent's kind, access, team and who it talks to without empty double-middots", async () => {
    api.getTeam.mockResolvedValue({
      ...PAGE,
      agents: [
        ...PAGE.agents.slice(0, 1),
        agent({ id: "planner", name: "Planner", team: "desk", access: "unknown" as AgentProfile["access"] }),
      ],
    });
    render(<Team />);
    const writer = await card("Writer");
    expect(writer.getByText("Role")).toBeInTheDocument();
    expect(writer.getByText("Auto · Desk")).toBeInTheDocument();
    expect(writer.getByText("Drafts posts.")).toBeInTheDocument();
    expect(writer.getByText("Talks to Planner")).toBeInTheDocument();
    const planner = await card("Planner");
    expect(planner.getByText("Desk")).toBeInTheDocument();
    expect(planner.queryByText(/·\s*·/)).toBeNull();
    expect((await card("Desk")).getByText("Led by Planner · 2 on it")).toBeInTheDocument();
    expect(await screen.findByText(TASKS_EMPTY)).toBeInTheDocument();
  });

  it("makes an agent from a kind with that kind's defaults and an id from its name", async () => {
    api.getTeam.mockResolvedValue({ ...PAGE, agents: [agent()], teams: [] });
    api.saveAgent.mockResolvedValue(PAGE);
    render(<Team />);
    await userEvent.click(await screen.findByRole("button", { name: "New role" }));
    const form = within(screen.getByRole("form", { name: "New role" }));
    await userEvent.type(form.getByLabelText("Name"), " House researcher ");
    await userEvent.type(form.getByLabelText("How it works and what it knows"), "Finds sources.");
    await userEvent.click(form.getByLabelText("Writer"));
    await userEvent.selectOptions(form.getByLabelText("Models"), "workhorse");
    await userEvent.click(form.getByRole("button", { name: "Make role" }));
    expect(api.saveAgent).toHaveBeenCalledWith(
      {
        id: "house-researcher",
        name: "House researcher",
        kind: "role",
        access: "auto",
        about: "Finds sources.",
        desktop: false,
        share: false,
        talks_to: ["writer"],
        model_tier: "workhorse",
      },
      true,
    );
    expect(await screen.findByText("Made House researcher.")).toBeInTheDocument();
    expect(screen.queryByRole("form", { name: "New role" })).toBeNull();
  });

  it("keeps a customer read only, off the desktop and without anyone to message", async () => {
    api.saveAgent.mockResolvedValue(PAGE);
    render(<Team />);
    // A form opened for another kind gives way to the kind clicked last.
    await userEvent.click(await screen.findByRole("button", { name: "New staff" }));
    await userEvent.click(screen.getByRole("button", { name: "New customer" }));
    expect(screen.queryByRole("form", { name: "New staff" })).toBeNull();
    const form = within(screen.getByRole("form", { name: "New customer" }));
    expect(form.getByLabelText("Access")).toBeDisabled();
    expect(form.getByLabelText("Access")).toHaveValue("read_only");
    expect(form.queryByText("Talks to")).toBeNull();
    expect(form.queryByLabelText(/desktop/)).toBeNull();
    await userEvent.type(form.getByLabelText("Name"), "Front desk");
    await userEvent.click(form.getByRole("button", { name: "Make customer" }));
    expect(api.saveAgent).toHaveBeenCalledWith(
      {
        id: "front-desk",
        name: "Front desk",
        kind: "customer",
        access: "read_only",
        about: "",
        desktop: false,
        share: false,
      },
      true,
    );
  });

  it("doesn't send back an agent or team removed while the form was open", async () => {
    api.removeAgent.mockResolvedValue({ ...PAGE, agents: [PAGE.agents[0]], teams: [] });
    api.saveAgent.mockResolvedValue(PAGE);
    render(<Team />);
    await userEvent.click((await card("Writer")).getByRole("button", { name: "Edit" }));
    await userEvent.click((await card("Planner")).getByRole("button", { name: "Remove" }));
    const ask = within(screen.getByRole("group", { name: "Remove Planner?" }));
    await userEvent.click(ask.getByRole("button", { name: "Remove" }));
    expect(await screen.findByText("Removed Planner.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.saveAgent).toHaveBeenCalledWith({ ...PAGE.agents[0], talks_to: [], team: "" }, false);
  });

  it("asks before removing an agent and says its folder stays", async () => {
    api.removeAgent.mockResolvedValue({ ...PAGE, agents: [PAGE.agents[1]] });
    render(<Team />);
    await userEvent.click((await card("Writer")).getByRole("button", { name: "Remove" }));
    const ask = within(screen.getByRole("group", { name: "Remove Writer?" }));
    expect(ask.getByText(KEPT_FOLDER, { exact: false })).toBeInTheDocument();
    await userEvent.click(ask.getByRole("button", { name: "Remove" }));
    expect(api.removeAgent).toHaveBeenCalledWith("writer");
    expect(await screen.findByText("Removed Writer.")).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "Writer" })).toBeNull();
  });

  it("shows a save the file refuses, and what a hand edit broke", async () => {
    api.getTeam.mockResolvedValue({ ...PAGE, problem: "`a` is on team `gone`, which doesn't exist." });
    api.saveAgent.mockRejectedValue("`writer` talks to `x`, which isn't an agent.");
    render(<Team />);
    expect(
      await screen.findByText("The team file breaks a rule: `a` is on team `gone`, which doesn't exist."),
    ).toBeInTheDocument();
    await userEvent.click((await card("Writer")).getByRole("button", { name: "Edit" }));
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.saveAgent).toHaveBeenCalledWith(PAGE.agents[0], false);
    expect(await screen.findByText("`writer` talks to `x`, which isn't an agent.")).toBeInTheDocument();
    expect(screen.getByRole("form", { name: "Edit Writer" })).toBeInTheDocument();
  });

  it("makes a team led by the agent picked", async () => {
    api.getTeam.mockResolvedValue({ ...PAGE, teams: [], agents: [agent(), agent({ id: "planner", name: "Planner" })] });
    api.saveTeam.mockResolvedValue(PAGE);
    render(<Team />);
    await userEvent.click(await screen.findByRole("button", { name: "New team" }));
    const form = within(screen.getByRole("form", { name: "New team" }));
    await userEvent.type(form.getByLabelText("Name"), "Front desk");
    await userEvent.selectOptions(form.getByLabelText("Lead"), "planner");
    await userEvent.click(form.getByRole("button", { name: "Make team" }));
    expect(api.saveTeam).toHaveBeenCalledWith({ id: "front-desk", name: "Front desk", lead: "planner" }, true);
  });

  it("offers only agents who lead no other team as a lead", async () => {
    render(<Team />);
    await userEvent.click(await screen.findByRole("button", { name: "New team" }));
    const form = within(screen.getByRole("form", { name: "New team" }));
    const leads = within(form.getByLabelText("Lead")).getAllByRole("option");
    expect(leads.map((o) => o.textContent)).toEqual(["Writer"]);
    expect(form.getByLabelText("Lead")).toHaveValue("writer");
    await userEvent.click(form.getByRole("button", { name: "Cancel" }));
    await userEvent.click((await card("Desk")).getByRole("button", { name: "Edit" }));
    const edit = within(screen.getByRole("form", { name: "Edit Desk" }));
    const both = within(edit.getByLabelText("Lead")).getAllByRole("option");
    expect(both.map((o) => o.textContent)).toEqual(["Writer", "Planner"]);
  });

  it("can't start a team when every agent already leads one", async () => {
    api.getTeam.mockResolvedValue({
      ...PAGE,
      agents: [PAGE.agents[1]],
    });
    render(<Team />);
    const add = await screen.findByRole("button", { name: "New team" });
    expect(add).toBeDisabled();
    expect(add).toHaveAttribute("title", "Every agent already leads a team");
  });

  it("lists who asked which agent what, newest first, and clears the log", async () => {
    api.getAgentTasks.mockResolvedValue([
      {
        id: "task-3",
        from: { peer: "d-1a2b" },
        to: "writer",
        state: "TASK_STATE_COMPLETED",
        asked: "When are you open?",
        reply: "9 to 5.",
        started_ms: 3,
        ended_ms: 4,
      },
      {
        id: "task-2",
        from: { agent: "planner" },
        to: "writer",
        state: "TASK_STATE_REJECTED",
        asked: "Draft the launch post.",
        reply: "too many agents are working",
        started_ms: 2,
        ended_ms: 3,
      },
      {
        id: "task-1",
        from: "person",
        to: "writer",
        state: "TASK_STATE_COMPLETED",
        asked: "Which router has the best range?",
        reply: "The mesh one.",
        started_ms: 1,
        ended_ms: 2,
      },
    ]);
    api.clearAgentTasks.mockResolvedValue();
    render(<Team />);
    const log = within(await screen.findByRole("list", { name: "Task log" }));
    const rows = log.getAllByRole("listitem").map((li) => li.getAttribute("aria-label"));
    expect(rows).toEqual([
      "A paired computer asked Writer",
      "Planner asked Writer",
      "You asked Writer",
    ]);
    const refused = within(log.getByRole("listitem", { name: "Planner asked Writer" }));
    expect(refused.getByText("Refused")).toBeInTheDocument();
    expect(refused.getByText(/^Planner asked Writer · /)).toBeInTheDocument();
    expect(refused.getByText("Why")).toBeInTheDocument();
    const answered = within(log.getByRole("listitem", { name: "You asked Writer" }));
    expect(answered.getByText("Answered")).toBeInTheDocument();
    expect(answered.getByText(/^You asked Writer · /)).toBeInTheDocument();
    expect(answered.getByText("The mesh one.")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Clear log" }));
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(api.clearAgentTasks).toHaveBeenCalledTimes(1);
    expect(await screen.findByText(TASKS_EMPTY)).toBeInTheDocument();
  });

  it("reads the log only while the page is shown, and says so when there are no agents", async () => {
    api.getTeam.mockResolvedValue(EMPTY);
    const { rerender } = render(<Team shown={false} />);
    expect(await screen.findByText(AGENTS_EMPTY)).toBeInTheDocument();
    expect(api.getAgentTasks).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "New team" })).toBeDisabled();
    rerender(<Team shown />);
    expect(await screen.findByText(TASKS_EMPTY)).toBeInTheDocument();
    expect(api.getAgentTasks).toHaveBeenCalledTimes(1);
  });

  it("shows semantic pills and cancels agent and team forms on Escape", async () => {
    api.getAgentTasks.mockResolvedValue([
      {
        id: "t-err",
        from: "person",
        to: "writer",
        state: "TASK_STATE_FAILED",
        asked: "Run task",
        reply: "Stopped",
        started_ms: 1,
        ended_ms: 2,
      },
    ]);
    render(<Team />);
    await screen.findByRole("list", { name: "Task log" });
    expect((await card("Writer")).getByText("Role")).toBeInTheDocument();
    expect(within(screen.getByRole("listitem", { name: "You asked Writer" })).getByText("Failed")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "New role" }));
    const agentForm = screen.getByRole("form", { name: "New role" });
    within(agentForm).getByLabelText("Name").focus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("form", { name: "New role" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "New team" }));
    const teamForm = screen.getByRole("form", { name: "New team" });
    within(teamForm).getByLabelText("Name").focus();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("form", { name: "New team" })).toBeNull();
  });
});

describe("Team page fixes", () => {
  it("offers only Read only and Auto, and never Ask first", async () => {
    render(<Team />);
    await userEvent.click(await screen.findByRole("button", { name: "New role" }));
    const access = within(screen.getByRole("form", { name: "New role" })).getByLabelText("Access");
    expect(access).toHaveValue("auto");
    expect(within(access).getAllByRole("option").map((o) => o.textContent)).toEqual(["Read only", "Auto"]);
  });

  it("puts the cursor in the name field when a form opens", async () => {
    render(<Team />);
    await userEvent.click(await screen.findByRole("button", { name: "New staff" }));
    expect(within(screen.getByRole("form", { name: "New staff" })).getByLabelText("Name")).toHaveFocus();
    await userEvent.click((await card("Desk")).getByRole("button", { name: "Edit" }));
    expect(within(screen.getByRole("form", { name: "Edit Desk" })).getByLabelText("Name")).toHaveFocus();
  });

  it("says who on a team may message whom", async () => {
    render(<Team />);
    expect(await screen.findByText(TEAM_RULE)).toHaveTextContent(
      "The lead and each member on a team may message each other. Members reach one another only through Talks to.",
    );
  });

  it("keeps the team of an agent that leads one, with the way to change it", async () => {
    render(<Team />);
    await userEvent.click((await card("Planner")).getByRole("button", { name: "Edit" }));
    const team = within(screen.getByRole("form", { name: "Edit Planner" })).getByLabelText("Team");
    expect(team).toBeDisabled();
    expect(team).toHaveValue("desk");
    expect(team).toHaveAttribute("title", LEADS_TEAM);
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await userEvent.click((await card("Writer")).getByRole("button", { name: "Edit" }));
    expect(within(screen.getByRole("form", { name: "Edit Writer" })).getByLabelText("Team")).toBeEnabled();
  });

  it("tells the person that removing a lead removes its team", async () => {
    render(<Team />);
    await userEvent.click((await card("Planner")).getByRole("button", { name: "Remove" }));
    const ask = within(screen.getByRole("group", { name: "Remove Planner?" }));
    expect(ask.getByText(`${KEPT_FOLDER} It leads Desk, which goes with it.`, { exact: false })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Keep" }));
    await userEvent.click((await card("Writer")).getByRole("button", { name: "Remove" }));
    const plain = within(screen.getByRole("group", { name: "Remove Writer?" }));
    expect(plain.queryByText(/which goes with it/)).toBeNull();
  });

  it("shows why the page didn't load and loads it again on Try again", async () => {
    api.getTeam.mockRejectedValueOnce("agent-team.json doesn't read as an agent team: expected value");
    render(<Team />);
    expect(await screen.findByText("agent-team.json doesn't read as an agent team: expected value")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "New role" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await card("Writer")).toBeTruthy();
    expect(api.getTeam).toHaveBeenCalledTimes(2);
    expect(screen.queryByText(/doesn't read as an agent team/)).toBeNull();
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  });
});

describe("the task log when a read fails", () => {
  it("keeps the messages it already showed", async () => {
    const asked: AgentTask = {
      id: "task-1",
      from: "person",
      to: "writer",
      state: "TASK_STATE_COMPLETED",
      asked: "Which router has the best range?",
      reply: "The mesh one.",
      started_ms: 1,
      ended_ms: 2,
    };
    api.getAgentTasks.mockResolvedValueOnce([asked]).mockRejectedValue("the log is busy");
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"], shouldAdvanceTime: true });
    try {
      render(<Team />);
      expect(await screen.findByText("Which router has the best range?")).toBeInTheDocument();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(5000);
      });
      expect(api.getAgentTasks).toHaveBeenCalledTimes(2);
      expect(screen.getByText("the log is busy")).toBeInTheDocument();
      expect(screen.getByText("Which router has the best range?")).toBeInTheDocument();
      expect(screen.queryByText(TASKS_EMPTY)).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows a repeated poll error once, does not re-emit over newer status, and clears on recovery", async () => {
    const asked: AgentTask = {
      id: "task-1",
      from: "person",
      to: "writer",
      state: "TASK_STATE_COMPLETED",
      asked: "Status check?",
      reply: "All green.",
      started_ms: 1,
      ended_ms: 2,
    };
    api.saveAgent.mockResolvedValue(PAGE);
    api.getAgentTasks
      .mockResolvedValueOnce([asked])
      .mockRejectedValueOnce("the log is busy")
      .mockRejectedValueOnce("the log is busy")
      .mockResolvedValueOnce([asked])
      .mockRejectedValueOnce("the log is busy")
      .mockResolvedValueOnce([asked]);

    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"], shouldAdvanceTime: true });
    try {
      render(<Team />);
      expect(await screen.findByText("Status check?")).toBeInTheDocument();
      expect(screen.queryByRole("status")).toBeNull();

      // Poll 2 fails -> error shown once.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(5000);
      });
      expect(screen.getByRole("status")).toHaveTextContent("the log is busy");

      // Saving an agent shows "Saved Writer."; Poll 3 failing with the same error does not bring it back.
      await userEvent.click((await card("Writer")).getByRole("button", { name: "Edit" }));
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(screen.getByRole("status")).toHaveTextContent("Saved Writer.");

      await act(async () => {
        await vi.advanceTimersByTimeAsync(5000);
      });
      expect(screen.getByRole("status")).toHaveTextContent("Saved Writer.");

      // Poll 4 succeeds (resets poll error state), then Poll 5 fails -> shows error again.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(5000);
      });
      expect(screen.getByRole("status")).toHaveTextContent("Saved Writer.");

      await act(async () => {
        await vi.advanceTimersByTimeAsync(5000);
      });
      expect(screen.getByRole("status")).toHaveTextContent("the log is busy");

      // Poll 6 succeeds while poll error is displayed -> clears it.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(5000);
      });
      expect(screen.queryByRole("status")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("Team poll errors and repeat saves", () => {
  it("clears a poll error thrown as an Error once the log reads again", async () => {
    const asked: AgentTask = {
      id: "task-1",
      from: "person",
      to: "writer",
      state: "TASK_STATE_COMPLETED",
      asked: "Status check?",
      reply: "All green.",
      started_ms: 1,
      ended_ms: 2,
    };
    api.getAgentTasks
      .mockResolvedValueOnce([asked])
      .mockRejectedValueOnce(new Error("the log is busy"))
      .mockResolvedValue([asked]);

    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"], shouldAdvanceTime: true });
    try {
      render(<Team />);
      expect(await screen.findByText("Status check?")).toBeInTheDocument();

      await act(async () => {
        await vi.advanceTimersByTimeAsync(5000);
      });
      const status = screen.getByRole("status");
      expect(status).toHaveTextContent("the log is busy");
      expect(status).not.toHaveTextContent("Error:");

      await act(async () => {
        await vi.advanceTimersByTimeAsync(5000);
      });
      expect(screen.queryByRole("status")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("saves once when the form is sent twice before the page updates", async () => {
    let finish: (page: TeamPage) => void = () => {};
    api.saveAgent.mockImplementation(
      () =>
        new Promise<TeamPage>((resolve) => {
          finish = resolve;
        }),
    );
    render(<Team />);
    await editWriter();
    const form = screen.getByRole("form", { name: "Edit Writer" });

    act(() => {
      fireEvent.submit(form);
      fireEvent.submit(form);
    });
    expect(api.saveAgent).toHaveBeenCalledTimes(1);

    await act(async () => {
      finish(PAGE);
    });
    expect(await screen.findByText("Saved Writer.")).toBeInTheDocument();
  });
});

describe("filtering the task log", () => {
  const entry = (id: string, from: AgentTask["from"], to: string, state: AgentTask["state"]): AgentTask => ({
    id,
    from,
    to,
    state,
    asked: id,
    reply: "",
    started_ms: 1,
    ended_ms: 2,
  });
  const LOG = [
    entry("sent", "person", "writer", "TASK_STATE_SUBMITTED"),
    entry("working", "person", "writer", "TASK_STATE_WORKING"),
    entry("needs-answer", "person", "writer", "TASK_STATE_INPUT_REQUIRED"),
    entry("needs-sign-in", "person", "writer", "TASK_STATE_AUTH_REQUIRED"),
    entry("answered", "person", "writer", "TASK_STATE_COMPLETED"),
    entry("stopped", "person", "writer", "TASK_STATE_CANCELED"),
    entry("failed", "person", "writer", "TASK_STATE_FAILED"),
    entry("refused", { agent: "planner" }, "writer", "TASK_STATE_REJECTED"),
    entry("peer", { peer: "laptop-1" }, "writer", "TASK_STATE_COMPLETED"),
  ];
  const asked = () =>
    within(screen.getByRole("list", { name: "Task log" }))
      .getAllByRole("listitem")
      .map((li) => li.querySelector(".card-title")?.textContent);
  const chip = (label: string) =>
    within(screen.getByRole("group", { name: "Filter by status" })).getByRole("button", { name: label });
  const open = async (log: AgentTask[]) => {
    api.getAgentTasks.mockResolvedValue(log);
    render(<Team />);
    await screen.findByRole("group", { name: "Filter by status" });
  };
  const agentSelect = () => screen.getByRole("combobox", { name: "Filter by agent" });

  it("narrows to running or failed entries, and All brings everything back", async () => {
    await open(LOG);
    expect(chip("All")).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByRole("button", { name: CLEAR_FILTER })).toBeNull();
    expect(screen.getByText("9 entries")).toBeInTheDocument();

    await userEvent.click(chip("Running"));
    expect(asked()).toEqual(["sent", "working", "needs-answer", "needs-sign-in"]);
    expect(chip("Running")).toHaveAttribute("aria-pressed", "true");
    expect(chip("All")).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByText("4 of 9 entries")).toBeInTheDocument();

    await userEvent.click(chip("Failed"));
    expect(asked()).toEqual(["failed", "refused"]);

    await userEvent.click(chip("All"));
    expect(asked()).toHaveLength(9);
  });

  it("filters by an agent on either side of a message, with status, until cleared", async () => {
    await open(LOG);
    expect(within(agentSelect()).getAllByRole("option").map((o) => o.textContent)).toEqual([
      "All agents",
      "Writer",
      "Planner",
    ]);

    await userEvent.selectOptions(agentSelect(), "Planner");
    expect(asked()).toEqual(["refused"]);
    await userEvent.click(chip("Running"));
    expect(screen.getByText(NO_MATCHING_TASKS)).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Task log" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: CLEAR_FILTER }));
    expect(asked()).toHaveLength(9);
    expect(agentSelect()).toHaveValue("");
    expect(chip("All")).toHaveAttribute("aria-pressed", "true");
    expect(screen.queryByText(NO_MATCHING_TASKS)).toBeNull();
  });

  it("offers no agent list when only one agent is in the log", async () => {
    await open([entry("answered", "person", "writer", "TASK_STATE_COMPLETED")]);
    expect(screen.queryByRole("combobox", { name: "Filter by agent" })).toBeNull();
    await userEvent.click(chip("Failed"));
    expect(screen.getByText(NO_MATCHING_TASKS)).toBeInTheDocument();
    expect(screen.getByText("0 of 1 entry")).toBeInTheDocument();
  });

  it("tells agents with the same name apart, and names a removed one by its id", async () => {
    api.getTeam.mockResolvedValue({ ...PAGE, agents: [agent(), agent({ id: "writer-2" })], teams: [] });
    await open([
      entry("a", "person", "writer", "TASK_STATE_COMPLETED"),
      entry("b", "person", "writer-2", "TASK_STATE_COMPLETED"),
      entry("c", "person", "old-helper", "TASK_STATE_COMPLETED"),
    ]);
    expect(within(agentSelect()).getAllByRole("option").map((o) => o.textContent)).toEqual([
      "All agents",
      "Writer (writer)",
      "Writer (writer-2)",
      "old-helper",
    ]);
  });

  it("starts unfiltered after the log is cleared", async () => {
    api.clearAgentTasks.mockResolvedValue();
    await open(LOG);
    await userEvent.click(chip("Failed"));
    await userEvent.click(screen.getByRole("button", { name: "Clear log" }));
    await userEvent.click(screen.getByRole("button", { name: "Clear" }));
    expect(await screen.findByText(TASKS_EMPTY)).toBeInTheDocument();
    expect(screen.getByText("0 entries")).toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Filter by status" })).toBeNull();
  });
});

describe("starting a chat from an agent card", () => {
  it("hands Chat the start of a message to that agent", async () => {
    const onChat = vi.fn();
    render(<Team onChat={onChat} />);
    await userEvent.click((await card("Planner")).getByRole("button", { name: "Chat" }));
    expect(onChat).toHaveBeenCalledExactlyOnceWith("Ask my agent Planner: ");
    expect((await card("Desk")).queryByRole("button", { name: "Chat" })).toBeNull();
  });

  it("names the id when two agents share a name", async () => {
    api.getTeam.mockResolvedValue({ ...PAGE, agents: [agent(), agent({ id: "writer-2" })], teams: [] });
    const onChat = vi.fn();
    render(<Team onChat={onChat} />);
    const rows = await screen.findAllByRole("listitem", { name: "Writer" });
    await userEvent.click(within(rows[1]).getByRole("button", { name: "Chat" }));
    expect(onChat).toHaveBeenCalledExactlyOnceWith("Ask my agent Writer (writer-2): ");
  });

  it("names the id when the name could also mean another agent", async () => {
    api.getTeam.mockResolvedValue({
      ...PAGE,
      agents: [agent({ id: "planner", name: "Research" }), agent({ id: "planner-2", name: "Planner" })],
      teams: [],
    });
    const onChat = vi.fn();
    render(<Team onChat={onChat} />);
    await userEvent.click((await card("Planner")).getByRole("button", { name: "Chat" }));
    await userEvent.click((await card("Research")).getByRole("button", { name: "Chat" }));
    expect(onChat.mock.calls).toEqual([["Ask my agent Planner (planner-2): "], ["Ask my agent Research: "]]);
  });

  it("offers no Chat button where there is no chat to open", async () => {
    render(<Team />);
    expect((await card("Writer")).queryByRole("button", { name: "Chat" })).toBeNull();
  });
});

describe("the no-paired-computers hint", () => {
  it("opens Devices from the hint without saving or closing the form", async () => {
    const onOpenDevices = vi.fn();
    render(<Team onOpenDevices={onOpenDevices} />);
    const form = await editWriter();
    await userEvent.click(await form.findByRole("button", { name: OPEN_DEVICES }));
    expect(onOpenDevices).toHaveBeenCalledOnce();
    expect(api.saveAgent).not.toHaveBeenCalled();
    expect(screen.getByRole("form", { name: "Edit Writer" })).toBeInTheDocument();
  });

  it("has no button where there is no Devices page, or once a computer is paired", async () => {
    const { unmount } = render(<Team />);
    let form = await editWriter();
    expect(await form.findByText(NO_COMPUTERS)).toBeInTheDocument();
    expect(form.queryByRole("button", { name: OPEN_DEVICES })).toBeNull();
    unmount();

    api.pairedComputers.mockResolvedValue([LAPTOP]);
    render(<Team onOpenDevices={vi.fn()} />);
    form = await editWriter();
    expect(await form.findByLabelText(LAPTOP_ROW)).toBeInTheDocument();
    expect(form.queryByRole("button", { name: OPEN_DEVICES })).toBeNull();
  });

  it("keeps the typed form and reads the computers again after a trip to Devices", async () => {
    const view = (shown: boolean) => (
      <Activity mode={shown ? "visible" : "hidden"}>
        <Team shown={shown} onOpenDevices={vi.fn()} />
      </Activity>
    );
    const { rerender } = render(view(true));
    await userEvent.click(await screen.findByRole("button", { name: "New role" }));
    const form = within(screen.getByRole("form", { name: "New role" }));
    await userEvent.type(form.getByLabelText("Name"), "Researcher");
    expect(await form.findByText(NO_COMPUTERS)).toBeInTheDocument();

    api.pairedComputers.mockResolvedValue([LAPTOP]);
    screen.getByLabelText("Name").blur();
    rerender(view(false));
    rerender(view(true));

    expect(await screen.findByLabelText(LAPTOP_ROW)).toBeInTheDocument();
    expect(screen.getByLabelText("Name")).toHaveValue("Researcher");
    expect(screen.getByLabelText("Name")).not.toHaveFocus();
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByRole("group", { name: DISCARD_QUESTION })).toBeInTheDocument();
  });
});

describe("discard confirmation on dirty Team forms", () => {
  it("asks before discarding a changed AgentForm on Escape, Cancel, or kind switch", async () => {
    render(<Team />);
    await userEvent.click(await screen.findByRole("button", { name: "New role" }));
    const roleForm = within(screen.getByRole("form", { name: "New role" }));
    await userEvent.type(roleForm.getByLabelText("Name"), "Researcher");
    await userEvent.type(roleForm.getByLabelText("How it works and what it knows"), "Checks primary sources.");

    // Escape asks instead of wiping typed text.
    await userEvent.keyboard("{Escape}");
    expect(roleForm.getByRole("group", { name: DISCARD_QUESTION })).toBeInTheDocument();
    await userEvent.click(roleForm.getByRole("button", { name: "Keep" }));
    expect(roleForm.queryByRole("group", { name: DISCARD_QUESTION })).toBeNull();
    expect(roleForm.getByLabelText("Name")).toHaveValue("Researcher");
    expect(roleForm.getByLabelText("How it works and what it knows")).toHaveValue("Checks primary sources.");

    // Switching kind (which would remount key={kind}) asks before discarding.
    await userEvent.click(screen.getByRole("button", { name: "New family" }));
    expect(screen.getByRole("form", { name: "New role" })).toBeInTheDocument();
    expect(roleForm.getByRole("group", { name: DISCARD_QUESTION })).toBeInTheDocument();
    await userEvent.click(roleForm.getByRole("button", { name: "Keep" }));
    expect(roleForm.getByLabelText("How it works and what it knows")).toHaveValue("Checks primary sources.");

    await userEvent.click(screen.getByRole("button", { name: "New family" }));
    await userEvent.click(roleForm.getByRole("button", { name: "Discard" }));
    expect(screen.queryByRole("form", { name: "New role" })).toBeNull();
    expect(screen.getByRole("form", { name: "New family" })).toBeInTheDocument();

    // Cancel on a changed Edit form asks and keeps edits on Keep, closes on Discard.
    const familyForm = within(screen.getByRole("form", { name: "New family" }));
    await userEvent.type(familyForm.getByLabelText("Name"), "Kin");
    await userEvent.click(familyForm.getByRole("button", { name: "Cancel" }));
    expect(familyForm.getByRole("group", { name: DISCARD_QUESTION })).toBeInTheDocument();
    await userEvent.click(familyForm.getByRole("button", { name: "Discard" }));
    expect(screen.queryByRole("form", { name: "New family" })).toBeNull();
  });

  it("asks before discarding a changed TeamForm on Escape or switching to another team", async () => {
    render(<Team />);
    await userEvent.click(await screen.findByRole("button", { name: "New team" }));
    const newForm = within(screen.getByRole("form", { name: "New team" }));
    await userEvent.type(newForm.getByLabelText("Name"), "Ops");

    await userEvent.keyboard("{Escape}");
    expect(newForm.getByRole("group", { name: DISCARD_QUESTION })).toBeInTheDocument();
    await userEvent.click(newForm.getByRole("button", { name: "Keep" }));
    expect(newForm.getByLabelText("Name")).toHaveValue("Ops");

    await userEvent.click((await card("Desk")).getByRole("button", { name: "Edit" }));
    expect(newForm.getByRole("group", { name: DISCARD_QUESTION })).toBeInTheDocument();
    await userEvent.click(newForm.getByRole("button", { name: "Discard" }));
    expect(screen.queryByRole("form", { name: "New team" })).toBeNull();
    expect(screen.getByRole("form", { name: "Edit Desk" })).toBeInTheDocument();
  });
});
