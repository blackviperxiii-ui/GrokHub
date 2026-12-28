import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import stylesCss from "../../styles.css?raw";
import modsCss from "../mods/Mods.css?raw";
import filamentCss from "./FilamentTab.css?raw";
import halotCss from "./HalotTab.css?raw";
import modelLibraryCss from "./ModelLibrary.css?raw";
import recentlyDeletedCss from "./RecentlyDeleted.css?raw";
import { Library } from "../../Library";
import { Mods } from "../../Mods";
import { ModelLibrary } from "./ModelLibrary";

vi.mock("../../api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api")>();
  return {
    ...actual,
    getLibrary: vi.fn().mockResolvedValue({
      steamFound: true,
      games: [{ appId: 101, name: "Rift Circuit", installed: true, lastPlayed: 1732500000, playtimeMin: 120 }],
    }),
    getBattlenet: vi.fn().mockResolvedValue({ found: false, games: [] }),
    getMission: vi.fn().mockResolvedValue({ mission: null, xp: { level: 1, xp: 0, next: 100 } }),
    libraryCover: vi.fn().mockResolvedValue(null),
    companionNote: vi.fn().mockResolvedValue({ game: "Rift Circuit", note: "" }),
    companionFrame: vi.fn().mockResolvedValue({ note: "", guidesUrl: "", news: [] }),
    modsGames: vi.fn().mockResolvedValue({
      games: [
        {
          id: "g1",
          name: "Hollow Peak",
          modeNote: "Safe mode.",
          newCount: 2,
          suggestionsHidden: false,
          sources: [{ id: "nexus", label: "Nexus Mods" }],
        },
      ],
      cant: [],
      status: "1 game ready",
      offline: false,
    }),
    modsForYou: vi.fn().mockResolvedValue([]),
    modsBrowse: vi.fn().mockResolvedValue({
      mods: [
        {
          id: "m1",
          name: "UI Suite",
          author: "tester",
          summary: "Clean overlays.",
          downloads: 1200,
          updated: 1732500000,
          iconUrl: null,
          pageUrl: "https://example.com/mod",
        },
      ],
      page: 0,
      more: false,
      note: null,
      cached: false,
    }),
  };
});

vi.mock("../../modsInstallApi", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../modsInstallApi")>();
  return {
    ...actual,
    modsRequested: vi.fn().mockResolvedValue(null),
    modsFiles: vi.fn().mockResolvedValue({
      author: "tester",
      pageUrl: "https://example.com/mod",
      files: [],
      blocked: null,
      needs: [],
      about: "Clean overlays.",
      note: null,
    }),
    onModsRequested: vi.fn().mockResolvedValue(() => {}),
    onModsPickup: vi.fn().mockResolvedValue(() => {}),
    onModsJob: vi.fn().mockResolvedValue(() => {}),
  };
});

vi.mock("./api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./api")>();
  return {
    ...actual,
    printLabTrash: vi.fn().mockResolvedValue([]),
  };
});

vi.mock("./thumbnail", () => ({
  modelThumbnail: vi.fn().mockResolvedValue(null),
}));

let sheet: HTMLStyleElement;

beforeEach(() => {
  sheet = document.createElement("style");
  sheet.textContent = [stylesCss, modsCss, filamentCss, halotCss, modelLibraryCss, recentlyDeletedCss].join("\n");
  document.head.appendChild(sheet);
});

afterEach(() => {
  sheet.remove();
  document.body.replaceChildren();
});

describe("Library, Mods, and Print Lab secondary tab polish", () => {
  it("frames Library tiles at rest, uses responsive SplitPane ratio, and groups detail sections", async () => {
    const { container } = render(<Library />);
    const tile = await screen.findByRole("button", { name: "Rift Circuit" });
    const split = container.querySelector(".library-body.split-pane") as HTMLElement;
    expect(split.style.getPropertyValue("--split-cols")).toBe("minmax(0, 1fr) clamp(300px, 24cqi, 440px)");
    expect(getComputedStyle(tile).borderTopStyle).toBe("solid");
    expect(getComputedStyle(tile).borderTopColor).not.toBe("transparent");
    expect(getComputedStyle(tile).borderTopColor).not.toBe("rgba(0, 0, 0, 0)");

    const detail = screen.getByRole("complementary", { name: "Game details" });
    expect(detail.querySelector(".library-detail-hero")).not.toBeNull();
    expect(detail.querySelector(".library-detail-summary")).not.toBeNull();
    expect(detail.querySelector(".library-detail-actions")).not.toBeNull();
  });

  it("styles Mods rail, active button, and browse drawer with shared card tokens", async () => {
    const user = userEvent.setup();
    render(<Mods />);
    const rail = await screen.findByRole("navigation", { name: "Moddable games" });
    expect(within(rail).getByText("Games")).toBeInTheDocument();

    const probe = document.createElement("div");
    probe.style.background = "var(--panel)";
    probe.style.borderRadius = "var(--radius-md)";
    document.body.appendChild(probe);
    const expectedBg = getComputedStyle(probe).backgroundColor;
    const expectedRadius = getComputedStyle(probe).borderRadius;

    const railCss = getComputedStyle(rail);
    expect(railCss.backgroundColor).toBe(expectedBg);
    expect(railCss.borderRadius).toBe(expectedRadius);

    const active = within(rail).getByRole("button", { name: /Hollow Peak/ });
    expect(active).toHaveAttribute("aria-pressed", "true");

    const viewBtn = await screen.findByRole("button", { name: "View" });
    await user.click(viewBtn);
    const drawer = await screen.findByRole("complementary", { name: "UI Suite details" });
    const drawerCss = getComputedStyle(drawer);
    expect(drawerCss.backgroundColor).toBe(expectedBg);
    expect(drawerCss.borderRadius).toBe(expectedRadius);
    expect(drawerCss.maxWidth).toBe("100%");
    expect(drawer.querySelector(".mods-drawer-section")).not.toBeNull();
  });

  it("uses theme tokens with no nested scroll traps across Print Lab secondary stylesheets", () => {
    for (const css of [filamentCss, halotCss, modelLibraryCss, recentlyDeletedCss]) {
      expect(css).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
      expect(css).not.toContain("currentColor");
    }

    const listEl = document.createElement("div");
    listEl.className = "print-lab-library-list";
    document.body.appendChild(listEl);
    expect(getComputedStyle(listEl).overflowY).not.toBe("auto");

    const trash = document.createElement("div");
    trash.className = "print-lab-trash";
    const trashList = document.createElement("ul");
    trash.appendChild(trashList);
    document.body.appendChild(trash);
    expect(getComputedStyle(trashList).overflowY).not.toBe("auto");

    const issues = document.createElement("ul");
    issues.className = "halot-issue-list";
    document.body.appendChild(issues);
    expect(getComputedStyle(issues).overflowY).not.toBe("auto");
  });

  it("renders ModelLibrary action buttons as quiet controls without nested scroll traps", async () => {
    render(
      <ModelLibrary
        models={[{ name: "cube.stl", format: "stl", size: 1024, modified: 1732500000 }]}
        picked=""
        busy={false}
        dragging={false}
        revision={0}
        onPick={vi.fn()}
        onRename={vi.fn().mockResolvedValue(true)}
        onDelete={vi.fn().mockResolvedValue(true)}
        onRestore={vi.fn().mockResolvedValue(undefined)}
        onPurge={vi.fn().mockResolvedValue(undefined)}
        onRefresh={vi.fn()}
      />,
    );
    const rename = await screen.findByRole("button", { name: "Rename cube.stl" });
    const del = await screen.findByRole("button", { name: "Delete cube.stl" });
    expect(rename).toHaveClass("quiet");
    expect(del).toHaveClass("quiet");
  });
});
