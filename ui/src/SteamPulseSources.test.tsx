import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SteamPulse } from "./api";

const api = vi.hoisted(() => ({
  getSteamPulse: vi.fn<() => Promise<SteamPulse>>(),
  setSteamAchievements: vi.fn<(on: boolean) => Promise<SteamPulse>>(),
  setSteamWishlist: vi.fn<(on: boolean) => Promise<SteamPulse>>(),
  setSteamWishlistThreshold: vi.fn<(threshold: string) => Promise<SteamPulse>>(),
  saveSteamId: vi.fn<(draft: string, useLocal: boolean) => Promise<SteamPulse>>(),
  forgetSteamId: vi.fn<() => Promise<SteamPulse>>(),
  steamCheckNow: vi.fn<(module: "achievements" | "deals") => Promise<SteamPulse>>(),
}));

vi.mock("./api", () => api);

import {
  ACHIEVEMENTS_LABEL,
  STEAM_ID_SAVED,
  SteamPulseSources,
  WISHLIST_LABEL,
} from "./SteamPulseSources";

const THRESHOLDS = [
  { key: "anySale", label: "Any sale" },
  { key: "off25", label: "25% off or more" },
  { key: "off50", label: "50% off or more" },
  { key: "lowest", label: "Lowest price seen" },
];

function base(over: Partial<SteamPulse> = {}): SteamPulse {
  return {
    achievementsOn: false,
    wishlistOn: false,
    threshold: "anySale",
    thresholds: THRESHOLDS,
    hasId: false,
    canUseLocal: false,
    achNote: "",
    wishNote: "",
    achPrivate: false,
    wishPrivate: false,
    ...over,
  };
}

describe("SteamPulseSources", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
  });

  it("renders rows off by default and toggles save", async () => {
    api.getSteamPulse.mockResolvedValue(base());
    api.setSteamWishlist.mockResolvedValue(base({ wishlistOn: true }));
    api.setSteamAchievements.mockResolvedValue(
      base({ wishlistOn: true, achievementsOn: true }),
    );
    render(<SteamPulseSources />);
    const wish = await screen.findByRole("switch", { name: WISHLIST_LABEL });
    expect(wish).toHaveAttribute("aria-checked", "false");
    await userEvent.click(wish);
    expect(api.setSteamWishlist).toHaveBeenCalledWith(true);
    expect(await screen.findByLabelText("SteamID64 or profiles link")).toBeVisible();

    await userEvent.click(screen.getByRole("switch", { name: ACHIEVEMENTS_LABEL }));
    expect(api.setSteamAchievements).toHaveBeenCalledWith(true);
  });

  it("shows SteamID saved without digits and Check now", async () => {
    api.getSteamPulse.mockResolvedValue(base({ wishlistOn: true, hasId: true }));
    api.steamCheckNow.mockResolvedValue(
      base({ wishlistOn: true, hasId: true, wishNote: "Checking your wishlist…" }),
    );
    render(<SteamPulseSources />);
    const row = await screen.findByRole("group", { name: "Steam account" });
    expect(within(row).getByText(STEAM_ID_SAVED)).toBeVisible();
    expect(screen.queryByDisplayValue(/7656/)).toBeNull();
    await userEvent.click(within(row).getByRole("button", { name: "Check now" }));
    expect(api.steamCheckNow).toHaveBeenCalledWith("deals");
    expect(await screen.findByText("Checking your wishlist…")).toBeVisible();
  });

  it("saves a password-style SteamID draft", async () => {
    api.getSteamPulse.mockResolvedValue(base({ wishlistOn: true }));
    api.saveSteamId.mockResolvedValue(base({ wishlistOn: true, hasId: true }));
    render(<SteamPulseSources />);
    const box = await screen.findByLabelText("SteamID64 or profiles link");
    expect(box).toHaveAttribute("type", "password");
    await userEvent.type(box, "76561197960278073");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(api.saveSteamId).toHaveBeenCalledWith("76561197960278073", false);
    expect(await screen.findByText(STEAM_ID_SAVED)).toBeVisible();
  });

  it("shows one SteamID row and one Check now when both sources are on", async () => {
    const both = base({ wishlistOn: true, achievementsOn: true, hasId: true });
    api.getSteamPulse.mockResolvedValue(both);
    api.steamCheckNow.mockResolvedValue(both);
    render(<SteamPulseSources />);
    await screen.findByRole("group", { name: "Steam account" });
    expect(screen.getAllByText(STEAM_ID_SAVED)).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: "Forget" })).toHaveLength(1);
    await userEvent.click(screen.getByRole("button", { name: "Check now" }));
    expect(api.steamCheckNow.mock.calls).toEqual([["deals"], ["achievements"]]);
  });

  it("asks for the SteamID once when both sources are on", async () => {
    api.getSteamPulse.mockResolvedValue(base({ wishlistOn: true, achievementsOn: true }));
    render(<SteamPulseSources />);
    expect(await screen.findAllByLabelText("SteamID64 or profiles link")).toHaveLength(1);
  });

  it("shows no SteamID row while both sources are off", async () => {
    api.getSteamPulse.mockResolvedValue(base());
    render(<SteamPulseSources />);
    await screen.findByRole("switch", { name: WISHLIST_LABEL });
    expect(screen.queryByRole("group", { name: "Steam account" })).toBeNull();
  });

  it("shows status--error and a quiet Try again button on load error, and marks secondary actions quiet", async () => {
    api.getSteamPulse
      .mockRejectedValueOnce("Steam config unreadable.")
      .mockResolvedValueOnce(base({ wishlistOn: true, hasId: true }));
    render(<SteamPulseSources />);
    const status = await screen.findByRole("status");
    expect(status).toHaveClass("status", "status--error");
    expect(status).toHaveTextContent("Steam config unreadable.");
    const retry = screen.getByRole("button", { name: "Try again" });
    expect(retry).toHaveClass("quiet");
    await userEvent.click(retry);
    expect(await screen.findByRole("group", { name: "Steam account" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Check now" })).toHaveClass("quiet");
    expect(screen.getByRole("button", { name: "Forget" })).toHaveClass("quiet");
  });

  it("shows primary Use the account on this PC button when canUseLocal is true and saves with one click", async () => {
    api.getSteamPulse.mockResolvedValue(base({ wishlistOn: true, canUseLocal: true }));
    api.saveSteamId.mockResolvedValue(base({ wishlistOn: true, hasId: true, canUseLocal: true }));
    render(<SteamPulseSources />);

    const account = await screen.findByRole("group", { name: "Steam account" });
    const useLocal = within(account).getByRole("button", { name: "Use the account on this PC" });
    expect(useLocal).not.toHaveClass("quiet");
    expect(screen.getByText("Add your Steam account to start.")).toBeVisible();
    expect(within(account).queryByLabelText("SteamID64 or profiles link")).toBeNull();

    await userEvent.click(within(account).getByRole("button", { name: "Use a different account" }));
    expect(within(account).getByLabelText("SteamID64 or profiles link")).toHaveAttribute(
      "placeholder",
      "Your Steam number or profile link",
    );

    await userEvent.click(useLocal);
    expect(api.saveSteamId).toHaveBeenCalledTimes(1);
    expect(api.saveSteamId).toHaveBeenCalledWith("", true);
    expect(await screen.findByText(STEAM_ID_SAVED)).toBeVisible();
  });

  it("toggles Show/Hide while typing, shows Check now status, and confirms Forget", async () => {
    api.getSteamPulse.mockResolvedValue(base({ wishlistOn: true }));
    api.saveSteamId.mockResolvedValue(base({ wishlistOn: true, hasId: true }));
    api.steamCheckNow.mockResolvedValue(base({ wishlistOn: true, hasId: true }));
    api.forgetSteamId.mockResolvedValue(base({ wishlistOn: true, hasId: false }));
    render(<SteamPulseSources />);

    const input = await screen.findByLabelText("SteamID64 or profiles link");
    expect(input).toHaveAttribute("type", "password");
    await userEvent.click(screen.getByRole("button", { name: "Show" }));
    expect(input).toHaveAttribute("type", "text");
    await userEvent.type(input, "76561197960278073");
    await userEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByText(STEAM_ID_SAVED)).toBeVisible();

    await userEvent.click(screen.getByRole("button", { name: "Check now" }));
    expect(await screen.findByRole("status")).toHaveTextContent("Checked just now.");

    await userEvent.click(screen.getByRole("button", { name: "Forget" }));
    expect(api.forgetSteamId).not.toHaveBeenCalled();
    const confirm = screen.getByRole("group", { name: "Forget your saved Steam account?" });
    await userEvent.click(within(confirm).getByRole("button", { name: "Keep" }));
    expect(api.forgetSteamId).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Forget" }));
    await userEvent.click(
      within(screen.getByRole("group", { name: "Forget your saved Steam account?" })).getByRole("button", {
        name: "Forget",
      }),
    );
    expect(api.forgetSteamId).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("Add your Steam account to start.")).toBeVisible();
  });
});
