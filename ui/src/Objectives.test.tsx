import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Mission, MissionPage, Xp } from "./api";

const api = vi.hoisted(() => ({
  getMission: vi.fn<(conversationId?: string) => Promise<MissionPage>>(),
  setMissionDone: vi.fn<(done: boolean, conversationId?: string) => Promise<MissionPage>>(),
  getGoals: vi.fn(() =>
    Promise.resolve({ today: [], mine: [], suggested: [], season: { label: "Oct to Dec 2026", done: 0, trophies: [], badges: [] } }),
  ),
  goalAct: vi.fn(),
}));

vi.mock("./api", () => api);

import { NO_STEPS } from "./xp";
import stylesCss from "./styles.css?raw";
import { dayCaption, Objectives } from "./Objectives";
import { VIEW_LABELS, views } from "./Palette";

const XP: Xp = {
  level: 1,
  title: "Rookie",
  xp: 0,
  nextLevelXp: 200,
  frac: 0,
  today: 0,
  week: { days: [false, false, false, false, false, false, false], today: 2, active: 0, target: 2, inARow: 0, played: 0, freezes: 2 },
};

function mission(over: Partial<Mission> = {}): Mission {
  return {
    conversationId: "shell-m",
    title: "Ship the release",
    status: "active",
    done: 0,
    total: 3,
    canAccept: false,
    accepted: false,
    steps: [
      { id: "1", text: "Write the notes", status: "unverified" },
      { id: "2", text: "Old plan", status: "cancelled" },
      { id: "3", text: "Tag it", status: "attempted" },
      { id: "4", text: "Announce it", status: "planned" },
    ],
    ...over,
  };
}

function view(props: Partial<{ remote: boolean; onOpenChat: (id: string) => void; onHome: () => void }> = {}) {
  return render(
    <Objectives conversationId="shell-m" remote={false} onOpenChat={vi.fn()} onHome={vi.fn()} {...props} />,
  );
}

describe("Objectives", () => {
  beforeEach(() => {
    api.getMission.mockReset();
    api.setMissionDone.mockReset();
  });

  it("lists the open chat's steps with the cabin's tags, the current one marked", async () => {
    api.getMission.mockResolvedValue({ mission: mission(), xp: { ...XP, level: 2, xp: 320, nextLevelXp: 450, frac: 0.48, today: 110 } });
    const onOpenChat = vi.fn();
    view({ onOpenChat });
    const list = await screen.findByRole("list", { name: "Steps" });
    expect(api.getMission).toHaveBeenCalledWith("shell-m");
    const rows = within(list).getAllByRole("listitem");
    expect(rows.map((r) => r.textContent)).toEqual(["Write the notesCHECK", "Tag itIN PROGRESS", "Announce it"]);
    expect(rows[0]).toHaveClass("unverified", "current");
    expect(rows[1]).not.toHaveClass("current");
    expect(screen.getByText("0 / 3")).toBeInTheDocument();
    expect(screen.getByText("320 / 450 XP")).toBeInTheDocument();
    expect(screen.getByText("+110 XP today")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Accept as done" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Open the chat" }));
    expect(onOpenChat).toHaveBeenCalledWith("shell-m");
  });

  it("Accept as done writes through the desktop and shows the checked steps", async () => {
    const closed = mission({
      canAccept: true,
      steps: [
        { id: "1", text: "Write the notes", status: "unverified" },
        { id: "2", text: "Tag it", status: "unverified" },
      ],
      total: 2,
    });
    api.getMission.mockResolvedValue({ mission: closed, xp: XP });
    api.setMissionDone.mockResolvedValue({
      mission: {
        ...closed,
        status: "done",
        done: 2,
        canAccept: false,
        accepted: true,
        steps: closed.steps.map((s) => ({ ...s, status: "verified" as const })),
      },
      xp: { ...XP, xp: 160, frac: 0.8, today: 160 },
    });
    view();
    await userEvent.click(await screen.findByRole("button", { name: "Accept as done" }));
    expect(api.setMissionDone).toHaveBeenCalledWith(true, "shell-m");
    expect(await screen.findByText("2 / 2")).toBeInTheDocument();
    expect(await screen.findByText("160 / 200 XP")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Accepted.");
    expect(screen.queryByRole("button", { name: "Accept as done" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(api.setMissionDone).toHaveBeenLastCalledWith(false, "shell-m");
  });

  it("the web app reads the checklist but never accepts it", async () => {
    api.getMission.mockResolvedValue({ mission: mission({ canAccept: true, accepted: true }), xp: XP });
    view({ remote: true });
    expect(await screen.findByText("Tag it")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Accept as done" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("no checklist asks for a plan, and Back goes Home", async () => {
    api.getMission.mockResolvedValue({
      mission: null,
      xp: { ...XP, week: { ...XP.week, days: [true, true, false, false, false, false, false], active: 2, inARow: 3 } },
    });
    const onHome = vi.fn();
    view({ onHome });
    expect(await screen.findByText(NO_STEPS)).toBeInTheDocument();
    expect(screen.getByText("This week: 2 of 2 days")).toBeInTheDocument();
    expect(screen.getByText("3")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Back to Home" }));
    expect(onHome).toHaveBeenCalled();
  });

  it("when the checklist can't load the goals still show and Try again reloads it", async () => {
    api.getMission.mockRejectedValueOnce("Couldn't read the checklist");
    api.getMission.mockResolvedValueOnce({ mission: mission(), xp: XP });
    view();
    expect(await screen.findByText("Couldn't read the checklist")).toBeInTheDocument();
    expect(screen.queryByText("Loading objectives…")).toBeNull();
    expect(await screen.findByRole("textbox", { name: "New goal" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Tag it")).toBeInTheDocument();
    expect(screen.queryByText("Couldn't read the checklist")).toBeNull();
    expect(api.getMission).toHaveBeenCalledTimes(2);
  });

  it("writes the day as the cabin's caption", () => {
    expect(dayCaption(new Date(2026, 9, 28))).toBe("WEDNESDAY · OCT 28");
  });

  it("does not render a Workboards control, and the Workboard tab still exists", async () => {
    api.getMission.mockResolvedValue({ mission: mission(), xp: XP });
    view();
    expect(await screen.findByRole("heading", { name: "Objectives" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /workboards?/i })).toBeNull();
    expect(screen.queryByText(/workboards?/i)).toBeNull();
    const tabs = views({
      desktopControl: false,
      pulse: true,
      localAi: false,
      tray: false,
      webAccess: true,
      plugins: false,
      library: true,
      code: true,
    });
    expect(tabs).toContain("workboard");
    expect(VIEW_LABELS.workboard).toBe("Workboard");
  });

  it("puts the checklist, Today and This season in one grid, with a card per goal below", async () => {
    api.getMission.mockResolvedValue({ mission: mission({ canAccept: true }), xp: XP });
    api.getGoals.mockResolvedValueOnce({
      today: [],
      mine: [
        { id: "g1", title: "Finish Elden Ring", detail: "3 of 5", frac: 0.6, plusOne: false },
        { id: "g2", title: "Read twelve books", detail: "7 / 12", frac: 0.58, plusOne: true },
      ],
      suggested: [],
      season: { label: "Oct to Dec 2026", done: 0, trophies: [], badges: [] },
    } as never);
    render(
      <>
        <style>{stylesCss}</style>
        <Objectives conversationId="shell-m" remote={false} onOpenChat={vi.fn()} onHome={vi.fn()} />
      </>,
    );
    const goals = await screen.findByRole("list", { name: "Goals" });
    await screen.findByText("Tag it");
    const today = screen.getByRole("region", { name: "Today" });
    const grid = today.parentElement!;
    expect(getComputedStyle(grid).display).toBe("grid");
    expect(grid.children).toHaveLength(3);
    expect(grid.children[0]).toHaveTextContent("Today's objectives");
    expect(grid.children[1]).toBe(today);
    expect(grid.children[2]).toBe(screen.getByRole("region", { name: "This season" }));

    expect(grid.contains(goals)).toBe(false);
    expect(getComputedStyle(goals).display).toBe("grid");
    const items = within(goals).getAllByRole("listitem");
    expect(items).toHaveLength(2);
    for (const item of items) expect(getComputedStyle(item.lastElementChild!).marginTop).toBe("auto");
    expect(getComputedStyle(grid.children[0]!).maxWidth).toBe("100%");
    // A goal's bar shows its progress: an inline fill would ignore its width.
    const fill = within(items[0]!).getByRole("progressbar").firstElementChild!;
    expect(getComputedStyle(fill).display).toBe("block");
    expect(getComputedStyle(fill).width).toBe("60%");
  });

  it("syncs immediately from live planStore updates without waiting for a poll", async () => {
    const { publishLiveTodos, resetPlanStore } = await import("./features/todos/planStore");
    const { act } = await import("@testing-library/react");
    resetPlanStore();
    try {
      api.getMission.mockResolvedValue({
        mission: mission({
          done: 0,
          total: 4,
          steps: [
            { id: "s1", text: "Step one", status: "planned" },
            { id: "s2", text: "Step two", status: "planned" },
            { id: "s3", text: "Step three", status: "planned" },
            { id: "s4", text: "Step four", status: "planned" },
          ],
        }),
        xp: XP,
      });
      view();
      expect(await screen.findByText("0 / 4")).toBeInTheDocument();

      act(() => {
        publishLiveTodos(
          "shell-m",
          [
            { id: "s1", content: "Step one", status: "completed" },
            { id: "s2", content: "Step two", status: "completed" },
            { id: "s3", content: "Step three", status: "in_progress" },
            { id: "s4", content: "Step four", status: "pending" },
          ],
          {
            planId: "plan-live-1",
            conversationId: "shell-m",
            runId: "run-1",
            activeRunId: "run-1",
            origin: "user",
            trigger: "composer",
            state: "active",
            createdMs: 1,
            updatedMs: 2,
            revision: 2,
          },
        );
      });

      expect(await screen.findByText("2 / 4")).toBeInTheDocument();
      const list = screen.getByRole("list", { name: "Steps" });
      const rows = within(list).getAllByRole("listitem");
      expect(rows.map((r) => r.textContent)).toEqual([
        "Step oneDONE",
        "Step twoDONE",
        "Step threeIN PROGRESS",
        "Step four",
      ]);
      expect(api.getMission).toHaveBeenCalledTimes(1);
    } finally {
      resetPlanStore();
    }
  });
});
