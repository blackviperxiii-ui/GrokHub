import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PulseSourcesView } from "./api";

const api = vi.hoisted(() => ({
  getPulseSources: vi.fn<() => Promise<PulseSourcesView>>(),
  savePulseSources:
    vi.fn<(view: PulseSourcesView) => Promise<PulseSourcesView>>(),
}));

vi.mock("./api", async (importOriginal) => {
  const original = await importOriginal<typeof import("./api")>();
  return { ...original, getPulseSources: api.getPulseSources, savePulseSources: api.savePulseSources };
});

import { PulseSources, SOURCES_NOTE } from "./PulseSources";

function view(over: Partial<PulseSourcesView> = {}): PulseSourcesView {
  return {
    dailyDrop: {
      enabled: true,
      hackerNews: true,
      reddit: false,
      webSearch: false,
      github: false,
      youtube: false,
      rss: false,
    },
    askOffersEnabled: true,
    hobbyPaths: { rust: true, dailyMax: 2 },
    releaseRadarOn: true,
    ...over,
  };
}

function row(name: string) {
  const list = within(screen.getByRole("list", { name: "Source switches" }));
  return within(list.getByRole("listitem", { name }));
}

describe("PulseSources", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.savePulseSources.mockImplementation((v) => Promise.resolve(v));
  });

  it("renders the cabin's rows and toggles save", async () => {
    api.getPulseSources.mockResolvedValue(view());
    render(<PulseSources />);
    expect(await screen.findByText(SOURCES_NOTE)).toBeVisible();

    const radar = row("Release radar").getByRole("switch");
    expect(radar).toHaveAttribute("aria-checked", "true");
    await userEvent.click(radar);
    expect(api.savePulseSources).toHaveBeenCalledWith(
      expect.objectContaining({ releaseRadarOn: false }),
    );
    expect(row("Release radar").getByRole("switch")).toHaveAttribute(
      "aria-checked",
      "false",
    );

    const offers = row("Automate offers").getByRole("switch");
    await userEvent.click(offers);
    expect(api.savePulseSources).toHaveBeenLastCalledWith(
      expect.objectContaining({ askOffersEnabled: false }),
    );
  });

  it("has no hobby rows and keeps the stored hobby paths when a switch saves", async () => {
    api.getPulseSources.mockResolvedValue(view());
    render(<PulseSources />);
    await screen.findByText(SOURCES_NOTE);
    expect(screen.queryByRole("listitem", { name: "Hobby tips" })).toBeNull();
    expect(screen.queryByRole("listitem", { name: "Hobby projects" })).toBeNull();
    expect(screen.getAllByRole("switch")).toHaveLength(9);

    await userEvent.click(row("Release radar").getByRole("switch"));
    expect(api.savePulseSources).toHaveBeenCalledWith(
      expect.objectContaining({ hobbyPaths: { rust: true, dailyMax: 2 } }),
    );
  });
});
