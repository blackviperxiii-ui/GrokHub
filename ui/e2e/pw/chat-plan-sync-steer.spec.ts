import { test, expect, type Page } from "@playwright/test";
import { bootShell, openView } from "./helpers";

interface TodoItem {
  id: string;
  content: string;
  status: "pending" | "in_progress" | "completed" | "cancelled";
  how?: string;
}

const VIEWPORTS = [
  [1280, 720],
  [1920, 1080],
  [2560, 1440],
  [3440, 1440],
] as const;

const LONG_TITLE =
  "Audit all connector read paths and verify canonical request keys prevent duplicate loops across sequential and parallel batches";

async function bootChatWithMockEvents(page: Page, width: number, height: number) {
  await page.setViewportSize({ width, height });
  await page.addInitScript(() => {
    let stub: Window["__TAURI_INTERNALS__"] & {
      runCallback?: (id: number, data: unknown) => void;
    };
    const conversationId = "e2e-plan-sync-chat";
    let queuedTodos: TodoItem[] = [];

    Object.defineProperty(window, "__TAURI_INTERNALS__", {
      configurable: true,
      get: () => stub,
      set: (next: typeof stub) => {
        const real = next.invoke.bind(next);
        next.invoke = async (cmd, args) => {
          if (cmd === "get_start_chat") {
            return {
              id: conversationId,
              title: "Plan sync test",
              lines: [],
              earlier: 0,
            };
          }
          if (cmd === "load_chat") {
            return {
              id: conversationId,
              title: "Plan sync test",
              lines: [],
              earlier: 0,
            };
          }
          if (cmd === "get_queue") {
            return { todos: queuedTodos, tasks: [] };
          }
          if (cmd === "send_chat") {
            return new Promise(() => {});
          }
          if (cmd === "steer_chat") {
            return true;
          }
          if (cmd === "read_turn") {
            const a = (args ?? {}) as { text?: string };
            return {
              route: "steer",
              text: a.text ?? "",
              ack: "Got it, I'll fold that in after this step",
            };
          }
          if (cmd === "get_mission") {
            return {
              mission: null,
              xp: {
                level: 1,
                title: "Rookie",
                xp: 0,
                nextLevelXp: 200,
                frac: 0,
                today: 0,
                week: {
                  days: [false, false, false, false, false, false, false],
                  today: 2,
                  active: 0,
                  target: 2,
                  inARow: 0,
                  played: 0,
                  freezes: 2,
                },
              },
            };
          }
          return real(cmd, args);
        };
        stub = next;
      },
    });

    (window as unknown as {
      __E2E_SET_TODOS__: (rows: TodoItem[]) => void;
      __E2E_EMIT_CHAT__: (event: Record<string, unknown>) => void;
    }).__E2E_SET_TODOS__ = (rows: TodoItem[]) => {
      queuedTodos = rows;
    };
    (window as unknown as {
      __E2E_EMIT_CHAT__: (event: Record<string, unknown>) => void;
    }).__E2E_EMIT_CHAT__ = (event: Record<string, unknown>) => {
      const listeners =
        (window as unknown as { __GROKHUB_LISTENERS__?: Record<string, number[]> })
          .__GROKHUB_LISTENERS__?.["chat://event"] ?? [];
      for (const id of listeners) {
        stub.runCallback?.(id, {
          event: "chat://event",
          id,
          payload: {
            conversationId,
            event,
          },
        });
      }
    };
  });

  await bootShell(page, "ops-dark");
  await openView(page, "Chat");
  await expect(page.locator("form.composer textarea")).toBeVisible();
  await page.waitForTimeout(200);
}

async function emitTodos(page: Page, todos: TodoItem[], revision: number, state = "active") {
  await page.evaluate(
    ({ rows, rev, st }) => {
      const w = window as unknown as {
        __E2E_SET_TODOS__: (r: TodoItem[]) => void;
        __E2E_EMIT_CHAT__: (e: Record<string, unknown>) => void;
      };
      w.__E2E_SET_TODOS__(rows);
      w.__E2E_EMIT_CHAT__({
        kind: "todos",
        todos: rows,
        plan: {
          planId: "plan-e2e-1",
          conversationId: "e2e-plan-sync-chat",
          runId: "run-e2e-1",
          activeRunId: "run-e2e-1",
          origin: "user",
          trigger: "composer",
          state: st,
          createdMs: 1,
          updatedMs: rev * 1000,
          revision: rev,
        },
      });
    },
    { rows: todos, rev: revision, st: state },
  );
}

for (const [width, height] of VIEWPORTS) {
  test(`${width}x${height}: Plan/Objectives stay synced, Steered badge is gone, long row status stays aligned`, async ({
    page,
  }) => {
    const errors: string[] = [];
    page.on("pageerror", (err) => errors.push(err.message));

    await bootChatWithMockEvents(page, width, height);

    const composer = page.locator("form.composer textarea");
    await composer.fill("Start working through the 4-step plan");
    await composer.press("Enter");
    await expect(page.locator("form.composer").getByRole("button", { name: "Stop" })).toBeVisible();

    // Send a mid-turn steer and verify it renders as a plain user bubble without any Steered badge.
    await composer.fill("Create the helper repo first");
    await page.locator("form.composer").getByRole("button", { name: "Send" }).click();
    await expect(page.getByText("Create the helper repo first")).toBeVisible();
    await expect(page.locator(".steer-badge")).toHaveCount(0);

    // Emit initial 4-step plan with 2/4 done and one long title duplicating `how`.
    await emitTodos(
      page,
      [
        { id: "1", content: "Inspect card requirements", status: "completed" },
        { id: "2", content: "Fetch target repository metadata", status: "completed" },
        { id: "3", content: LONG_TITLE, status: "in_progress", how: LONG_TITLE },
        { id: "4", content: "Run tests and verify clean state", status: "pending" },
      ],
      1,
    );

    // Plan pill and rail/objectives sync immediately without waiting 30s.
    await expect(page.getByTestId("todo-plan").getByText("2/4", { exact: true })).toBeVisible();
    if (height >= 1080) {
      await expect(
        page.getByRole("region", { name: "Objectives" }).getByText("2 / 4", { exact: true }),
      ).toBeVisible();
    }
    await page.getByTestId("todo-plan").locator("button").first().click().catch(() => undefined);

    // Check single-title deduplication and single-line status alignment on visible plan rows.
    const rowMetrics = await page.evaluate((longTitle) => {
      const htmlOverflow = document.documentElement.scrollWidth - document.documentElement.clientWidth;
      const chat = document.querySelector(".chat");
      const chatOverflow = chat ? chat.scrollWidth - chat.clientWidth : 0;
      const rows = [...document.querySelectorAll(".todo-plan-open, .todo-plan-expand")];
      const longRow = rows.find((el) => (el.textContent ?? "").includes(longTitle));
      const stateEl = longRow?.querySelector(".todo-plan-state");
      const textEl = longRow?.querySelector(".todo-plan-text");
      const stateRect = stateEl?.getBoundingClientRect();
      const textRect = textEl?.getBoundingClientRect();
      const titleOccurrences = longRow
        ? (longRow.textContent ?? "").split(longTitle).length - 1
        : 0;
      const scrollTrap = [...document.querySelectorAll(".chat-side, .todo-plan-list")].some(
        (el) => {
          const style = getComputedStyle(el);
          return style.overflowY === "hidden" && el.scrollHeight > el.clientHeight + 2;
        },
      );
      return {
        htmlOverflow,
        chatOverflow,
        hasLongRow: Boolean(longRow),
        titleOccurrences,
        stateSameBand:
          stateRect && textRect
            ? stateRect.left >= textRect.right - 2 && stateRect.height <= 28
            : true,
        scrollTrap,
      };
    }, LONG_TITLE);

    expect(rowMetrics.htmlOverflow).toBeLessThanOrEqual(1);
    expect(rowMetrics.chatOverflow).toBeLessThanOrEqual(1);
    expect(rowMetrics.scrollTrap).toBe(false);
    if (rowMetrics.hasLongRow) {
      expect(rowMetrics.titleOccurrences).toBe(1);
      expect(rowMetrics.stateSameBand).toBe(true);
    }

    // Complete all 4 steps and verify 4/4 syncs live.
    await emitTodos(
      page,
      [
        { id: "1", content: "Inspect card requirements", status: "completed" },
        { id: "2", content: "Fetch target repository metadata", status: "completed" },
        { id: "3", content: LONG_TITLE, status: "completed", how: LONG_TITLE },
        { id: "4", content: "Run tests and verify clean state", status: "completed" },
      ],
      2,
      "completed",
    );
    await expect(page.getByTestId("todo-plan").getByText("4/4", { exact: true })).toBeVisible();
    if (height >= 1080) {
      await expect(
        page.getByRole("region", { name: "Objectives" }).getByText("4 / 4", { exact: true }),
      ).toBeVisible();
    }
    await expect(page.locator(".steer-badge")).toHaveCount(0);
    expect(errors).toEqual([]);
  });
}
