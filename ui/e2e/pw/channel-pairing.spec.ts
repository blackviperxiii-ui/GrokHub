import { test, expect, type Page } from "@playwright/test";
import { bootShell } from "./helpers";

const LONG =
  "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789ab";

type Pending = {
  id: string;
  channel: "telegram" | "discord" | "slack";
  channelName: string;
  label: string;
  expiresMs: number;
  notified: boolean;
};

const EMPTY_CHANNELS = {
  channels: [
    {
      kind: "telegram",
      name: "Telegram",
      setupLabel: "Telegram bot token",
      setupHint: "Paste the token.",
      live: true,
      connected: false,
      running: false,
      problem: null,
    },
    {
      kind: "discord",
      name: "Discord",
      setupLabel: "Discord bot token",
      setupHint: "Paste the token.",
      live: true,
      connected: false,
      running: false,
      problem: null,
    },
    {
      kind: "slack",
      name: "Slack",
      setupLabel: "Slack tokens",
      setupHint: "Coming next.",
      live: false,
      connected: false,
      running: false,
      problem: null,
    },
    {
      kind: "signal",
      name: "Signal",
      setupLabel: "Signal",
      setupHint: "Coming next.",
      live: false,
      connected: false,
      running: false,
      problem: null,
    },
    {
      kind: "email",
      name: "Email",
      setupLabel: "Email",
      setupHint: "Coming next.",
      live: false,
      connected: false,
      running: false,
      problem: null,
    },
  ],
  pending: [] as Array<{ id: string; channel: string; label: string; expiresMs: number }>,
  paired: [] as unknown[],
  webhooks: [] as unknown[],
  recent: [] as unknown[],
  newSecret: null,
  status: null,
};

/** Open Connectors even when it sits behind the rail's More overflow. */
async function openConnectors(page: Page) {
  const nav = page.getByRole("navigation", { name: "Views" });
  await nav.waitFor({ timeout: 15_000 });
  let btn = nav.getByRole("button", { name: "Connectors", exact: true });
  if ((await btn.count()) === 0) {
    const more = nav.locator("button.rail-more[aria-expanded='false']");
    if ((await more.count()) > 0) await more.click({ timeout: 15_000 });
    btn = nav.getByRole("button", { name: "Connectors", exact: true });
  }
  await btn.click({ timeout: 15_000 });
  await page.getByRole("heading", { name: "Phone and chat apps" }).waitFor({ timeout: 15_000 });
}

async function openChannelsWithPending(page: Page, pending: Pending[]) {
  await page.addInitScript(
    ({ rows, empty }) => {
      let stub: Window["__TAURI_INTERNALS__"];
      Object.defineProperty(window, "__TAURI_INTERNALS__", {
        configurable: true,
        get: () => stub,
        set: (next: Window["__TAURI_INTERNALS__"]) => {
          const real = next.invoke.bind(next);
          next.invoke = async (cmd, args) => {
            if (cmd === "get_channel_pairing_requests") return rows;
            if (cmd === "mark_channel_pairing_notified") return null;
            if (cmd === "get_channels") {
              return {
                ...empty,
                pending: rows.map((r) => ({
                  id: r.id,
                  channel: r.channel,
                  label: r.label,
                  expiresMs: r.expiresMs,
                })),
              };
            }
            return real(cmd, args);
          };
          stub = next;
        },
      });
    },
    { rows: pending, empty: EMPTY_CHANNELS },
  );

  await bootShell(page);
  await openConnectors(page);
}

const sizes = [
  { width: 1280, height: 720 },
  { width: 1920, height: 1080 },
  { width: 2560, height: 1440 },
  { width: 3440, height: 1440 },
] as const;

test.describe("channel pairing layout", () => {
  for (const size of sizes) {
    test(`Waiting to pair rows at ${size.width}x${size.height}`, async ({ page }, testInfo) => {
      const pending: Pending[] = [
        {
          id: "one",
          channel: "telegram",
          channelName: "Telegram",
          label: "@alice",
          expiresMs: Date.now() + 3_600_000,
          notified: true,
        },
        {
          id: "two",
          channel: "discord",
          channelName: "Discord",
          label: LONG,
          expiresMs: Date.now() + 3_600_000,
          notified: true,
        },
        {
          id: "three",
          channel: "slack",
          channelName: "Slack",
          label: "@carol",
          expiresMs: Date.now() + 3_600_000,
          notified: true,
        },
      ];
      await page.setViewportSize(size);
      await openChannelsWithPending(page, pending);

      const section = page.getByRole("list", { name: "Waiting to pair" });
      await expect(section).toBeVisible();
      const pairAlice = page.getByRole("button", { name: "Pair @alice on Telegram" });
      const ignoreAlice = page.getByRole("button", { name: "Ignore @alice on Telegram" });
      await expect(pairAlice).toBeVisible();
      await expect(ignoreAlice).toBeVisible();
      await expect(page.getByRole("button", { name: `Pair ${LONG} on Discord` })).toBeVisible();

      const aliceRow = section.locator(".channel-pairing-row").filter({ has: pairAlice });
      await expect(aliceRow.getByRole("button", { name: "Pair @alice on Telegram" })).toBeVisible();
      await expect(aliceRow.getByRole("button", { name: "Ignore @alice on Telegram" })).toBeVisible();

      const overflow = await page.evaluate(() => {
        const root = document.documentElement;
        return root.scrollWidth > root.clientWidth + 1;
      });
      expect(overflow).toBe(false);

      const shot = `/opt/cursor/artifacts/channel-pairing-${size.width}x${size.height}.png`;
      await page.screenshot({ path: shot, fullPage: false });
      await page.screenshot({
        path: testInfo.outputPath(`channel-pairing-${size.width}x${size.height}.png`),
        fullPage: false,
      });
    });
  }
});
