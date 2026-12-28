import { cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PulseAct, PulsePage, PulsePost } from "../../api";
import type { PulsePrint } from "./api";

const mocks = vi.hoisted(() => ({
  getPulse: vi.fn<() => Promise<PulsePage>>(),
  pulseAct: vi.fn<(id: string, act: PulseAct) => Promise<PulsePage>>(),
  pulseImage: vi.fn<(name: string) => Promise<string>>(),
  preparePrintLab: vi.fn<(id: string, choose?: boolean) => Promise<string | null>>(),
  openExternal: vi.fn<(url: string) => Promise<void>>(),
}));

vi.mock("../../api", () => ({
  getPulse: mocks.getPulse,
  pulseAct: mocks.pulseAct,
  pulseImage: mocks.pulseImage,
}));
vi.mock("./api", () => ({ preparePrintLab: mocks.preparePrintLab }));
vi.mock("../../external", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../external")>()),
  openExternal: mocks.openExternal,
}));

import { Pulse } from "../../Pulse";

function post(id: string, title: string, print3d?: PulsePrint): PulsePost {
  return {
    id,
    source: "GitHub",
    title,
    summary: "A printable model.",
    because: "",
    icon: "",
    why: "",
    images: print3d ? [`${id}.png`] : [],
    createdAt: 0,
    ago: "1h ago",
    link: `https://github.com/maker/${id}`,
    model: "",
    loved: false,
    verdict: null,
    more: "",
    items: [],
    chips: [],
    snooze: false,
    delete: false,
    save: false,
    saved: false,
    print3d,
  };
}

const chips = [
  { label: "MakerWorld", url: "https://makerworld.com/en/search/models?keyword=dragon" },
  { label: "Printables", url: "https://www.printables.com/search/models?q=dragon" },
  { label: "Thangs", url: "https://thangs.com/search/dragon?scope=all" },
  { label: "Creality Cloud", url: "https://www.crealitycloud.com/search/models?q=dragon" },
];

const dragon: PulsePrint = {
  price: "free",
  creator: "maker",
  explanation: "Because you have dragon",
  tags: ["dragon", "low poly"],
  printers: [{ label: "K2 Plus FDM / 350³ / CFS multicolor", fit: "fits" }],
  searchChips: chips,
  handoff: "auto",
};

const miniature: PulsePrint = {
  ...dragon,
  price: "paid",
  printers: [{ label: "Halot resin / pre-supported", fit: "suggested" }],
  handoff: "chooseFile",
};

function page(feed: PulsePost[]): PulsePage {
  return { feed, today: feed.length, ideas: [], note: "" };
}

let feed: PulsePost[];

beforeEach(() => {
  vi.stubGlobal("IntersectionObserver", undefined);
  feed = [
    post("dragon", "Articulated dragon", dragon),
    post("mini", "Dragon miniature", miniature),
    post("news", "Daily news"),
  ];
  mocks.getPulse.mockReset().mockImplementation(async () => page(feed));
  mocks.pulseImage.mockReset().mockImplementation(async (name) => `data:image/png;base64,${name}`);
  mocks.preparePrintLab.mockReset().mockResolvedValue("dragon.stl");
  mocks.openExternal.mockReset().mockResolvedValue();
  mocks.pulseAct.mockReset().mockImplementation(async (id, action) => {
    if (action === "love" || action === "unlove") {
      feed = feed.map((p) => (p.id === id ? { ...p, loved: action === "love" } : p));
    } else if (action === "less" || action === "mute") {
      feed = feed.filter((p) => p.id !== id);
    } else if (action === "undoLess" || action === "undoMute") {
      feed = [...feed, post(id, id === "mini" ? "Dragon miniature" : "Articulated dragon", id === "mini" ? miniature : dragon)];
    }
    return page(feed);
  });
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

async function openPrints(onOpenPrintLab?: (name: string) => void, remote = false) {
  const user = userEvent.setup();
  render(<Pulse onRun={() => {}} onOpenPrintLab={onOpenPrintLab} remote={remote} />);
  await user.click(await screen.findByRole("button", { name: "3D Prints" }));
  return { user, section: screen.getByRole("region", { name: "3D Prints" }) };
}

describe("Pulse 3D Prints", () => {
  it("shows model cards, filters prices, and opens outbound searches", async () => {
    const { user, section } = await openPrints();
    expect(within(section).queryByText("Daily news")).not.toBeInTheDocument();
    const card = within(section).getByRole("listitem", { name: "Articulated dragon" });
    expect(await within(card).findByRole("img", { name: "Preview of Articulated dragon" })).toHaveAttribute(
      "src",
      "data:image/png;base64,dragon.png",
    );
    expect(within(card).getByText("Free")).toBeInTheDocument();
    expect(within(card).getByText("Because you have dragon")).toBeInTheDocument();
    expect(within(card).getByText("Fits: K2 Plus FDM / 350³ / CFS multicolor")).toBeInTheDocument();

    const mini = within(section).getByRole("listitem", { name: "Dragon miniature" });
    expect(within(mini).getByText("Paid")).toBeInTheDocument();
    expect(within(mini).getByText("Halot resin / pre-supported")).toBeInTheDocument();

    const search = within(card).getByRole("group", { name: "Search for similar models" });
    for (const chip of chips) await user.click(within(search).getByRole("button", { name: chip.label }));
    expect(mocks.openExternal.mock.calls.map((c) => c[0])).toEqual([
      "https://makerworld.com/en/search/models?keyword=dragon",
      "https://www.printables.com/search/models?q=dragon",
      "https://thangs.com/search/dragon?scope=all",
      "https://www.crealitycloud.com/search/models?q=dragon",
    ]);

    await user.click(within(within(section).getByRole("group", { name: "Filter 3D prints" })).getByRole("button", { name: "Paid" }));
    expect(within(section).queryByRole("listitem", { name: "Articulated dragon" })).not.toBeInTheDocument();
    expect(within(section).getByRole("listitem", { name: "Dragon miniature" })).toBeInTheDocument();
  });

  it("records Like, Less and Mute and restores a muted card with Undo", async () => {
    const { user, section } = await openPrints();
    const card = () => within(section).getByRole("listitem", { name: "Articulated dragon" });
    await user.click(within(card()).getByRole("button", { name: "Like" }));
    await waitFor(() => expect(within(card()).getByRole("button", { name: "Like" })).toHaveAttribute("aria-pressed", "true"));
    await waitFor(() => expect(within(card()).getByRole("button", { name: "Like" })).toBeEnabled());
    await user.click(within(card()).getByRole("button", { name: "Like" }));
    await waitFor(() => expect(within(card()).getByRole("button", { name: "Like" })).toHaveAttribute("aria-pressed", "false"));
    await waitFor(() => expect(within(card()).getByRole("button", { name: "Less" })).toBeEnabled());

    await user.click(within(card()).getByRole("button", { name: "Less" }));
    await waitFor(() => expect(within(section).queryByRole("listitem", { name: "Articulated dragon" })).not.toBeInTheDocument());

    const mini = within(section).getByRole("listitem", { name: "Dragon miniature" });
    await waitFor(() => expect(within(mini).getByRole("button", { name: "Mute" })).toBeEnabled());
    await user.click(within(mini).getByRole("button", { name: "Mute" }));
    expect(await within(section).findByText(/No 3D print ideas yet/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Undo" }));
    expect(await within(section).findByRole("listitem", { name: "Dragon miniature" })).toBeInTheDocument();

    expect(mocks.pulseAct.mock.calls).toEqual([
      ["dragon", "love"],
      ["dragon", "unlove"],
      ["dragon", "less"],
      ["mini", "mute"],
      ["mini", "undoMute"],
    ]);
  });

  it("opens the prepared model in Print Lab and offers a file after a failed download", async () => {
    const open = vi.fn();
    const { user, section } = await openPrints(open);
    const card = within(section).getByRole("listitem", { name: "Articulated dragon" });
    await user.click(within(card).getByRole("button", { name: "Open in Print Lab" }));
    await waitFor(() => expect(open).toHaveBeenCalledWith("dragon.stl"));
    expect(mocks.preparePrintLab).toHaveBeenLastCalledWith("dragon", false);

    const mini = within(section).getByRole("listitem", { name: "Dragon miniature" });
    mocks.preparePrintLab.mockResolvedValueOnce(null);
    await user.click(within(mini).getByRole("button", { name: "Open in Print Lab" }));
    await waitFor(() => expect(within(mini).getByRole("button", { name: "Open in Print Lab" })).toBeEnabled());
    expect(open).toHaveBeenCalledTimes(1);

    mocks.preparePrintLab.mockRejectedValueOnce(new Error("The model download failed (HTTP 404)."));
    await user.click(within(card).getByRole("button", { name: "Open in Print Lab" }));
    expect(await within(card).findByRole("alert")).toHaveTextContent("The model download failed (HTTP 404).");
    expect(open).toHaveBeenCalledTimes(1);

    expect(mocks.pulseAct.mock.calls).toEqual([["dragon", "opened"]]);

    mocks.preparePrintLab.mockResolvedValueOnce("chosen.3mf");
    await user.click(within(card).getByRole("button", { name: "Choose downloaded file" }));
    await waitFor(() => expect(open).toHaveBeenLastCalledWith("chosen.3mf"));
    expect(mocks.preparePrintLab).toHaveBeenLastCalledWith("dragon", true);
    expect(mocks.pulseAct.mock.calls).toEqual([
      ["dragon", "opened"],
      ["dragon", "opened"],
    ]);
  });

  it("keeps Print Lab on the desktop for a paired browser", async () => {
    const { section } = await openPrints(vi.fn(), true);
    expect(within(section).queryByRole("button", { name: "Open in Print Lab" })).not.toBeInTheDocument();
    expect(within(section).getAllByRole("button", { name: "View source" })).toHaveLength(2);
  });
});
