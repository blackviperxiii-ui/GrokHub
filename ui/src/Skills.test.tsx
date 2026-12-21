import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  SkillDetail,
  SkillLibraryPage,
  SkillPage,
  SkillRow,
  SkillSource,
  SkillsHubHit,
  SkillsHubInstall,
  SkillLibraryInstall,
  StoreActionOutcome,
  StoreCatalogItem,
  StoreCatalogPage,
  VstackStatus,
} from "./api";

const api = vi.hoisted(() => ({
  getSkills: vi.fn<() => Promise<SkillPage>>(),
  getSkillLibrary: vi.fn<() => Promise<SkillLibraryPage>>(),
  getStoreCatalog: vi.fn<() => Promise<StoreCatalogPage>>(),
  installLibrarySkill: vi.fn<(id: string) => Promise<SkillLibraryInstall>>(),
  installLibraryPack: vi.fn<(packId: string) => Promise<SkillLibraryInstall>>(),
  installStoreItem: vi.fn<(id: string) => Promise<StoreActionOutcome>>(),
  rollbackStoreItem: vi.fn<(id: string) => Promise<StoreActionOutcome>>(),
  removeStoreItem: vi.fn<(id: string) => Promise<StoreActionOutcome>>(),
  openSkillFolder:
    vi.fn<(source: SkillSource, name: string) => Promise<void>>(),
  setSkillOn: vi.fn<(name: string, on: boolean) => Promise<SkillPage>>(),
  archiveSkill: vi.fn<(name: string) => Promise<SkillPage>>(),
  restoreSkill: vi.fn<(name: string) => Promise<SkillPage>>(),
  removeChatSkill: vi.fn<(name: string) => Promise<SkillPage>>(),
  restoreChatSkill: vi.fn<(name: string) => Promise<SkillPage>>(),
  createSkill: vi.fn<(name: string, what: string) => Promise<SkillPage>>(),
  getSkillDetail: vi.fn<(name: string) => Promise<SkillDetail>>(),
  editSkill: vi.fn<
    (
      name: string,
      description: string,
      trigger: string,
      instructions: string,
    ) => Promise<SkillPage>
  >(),
  searchSkillsHub: vi.fn<(query: string) => Promise<SkillsHubHit[]>>(),
  installSkillsHub: vi.fn<(hit: SkillsHubHit) => Promise<SkillsHubInstall>>(),
  setSkillCuratorEnabled: vi.fn<(enabled: boolean) => Promise<SkillPage>>(),
  vstackSyncStatus: vi.fn(),
  vstackSyncNow: vi.fn(),
}));

vi.mock("./api", () => api);

import {
  filterLibrarySkills,
  filterSkills,
  SKILL_GROUPS,
  SKILL_OFF_NOTE,
  Skills,
  SKILLS_LIBRARY_FAILED,
  SKILLS_LIBRARY_LOADING,
  SKILLS_EMPTY,
  SKILLS_HUB_NOTE,
  SKILLS_LIBRARY_NOTE,
  SKILLS_NONE_MATCHED,
} from "./Skills";

function row(over: Partial<SkillRow>): SkillRow {
  return {
    name: "tidy",
    description: "Tidy the repo",
    trigger: "Use the tidy skill.",
    source: "cabin",
    folder: "/home/user/.config/GrokHub/skills/tidy",
    on: true,
    ...over,
  };
}

const ROWS: SkillRow[] = [
  row({
    name: "deploy-site",
    description: "Ship the site",
    trigger: "deploy the site",
  }),
  row({
    name: "lint-fix",
    description: "Fix lint warnings",
    trigger: "Use the lint-fix skill.",
    source: "project",
  }),
  row({
    name: "qa-walkthrough",
    description: "Ship check",
    trigger: "Use the qa-walkthrough skill.",
    source: "plugin",
    folder: "",
  }),
];

function names() {
  return screen
    .queryAllByRole("listitem")
    .map((item) => item.getAttribute("aria-label"));
}

describe("filterSkills", () => {
  it("matches the name, the description or the trigger, ignoring case", () => {
    expect(filterSkills(ROWS, "LINT").map((r) => r.name)).toEqual(["lint-fix"]);
    expect(filterSkills(ROWS, "ship").map((r) => r.name)).toEqual([
      "deploy-site",
      "qa-walkthrough",
    ]);
    expect(filterSkills(ROWS, "the site").map((r) => r.name)).toEqual([
      "deploy-site",
    ]);
    expect(filterSkills(ROWS, "  ").map((r) => r.name)).toEqual([
      "deploy-site",
      "lint-fix",
      "qa-walkthrough",
    ]);
    expect(filterSkills(ROWS, "zzz")).toEqual([]);
  });
});

const VSTACK: VstackStatus = {
  repo: "https://github.com/blackviperxiii-ui/vstack",
  source: "bundled",
  version: "1.4.0",
  tag: "v1.4.0",
  commit: "11cca98b4a55da3118f51e749ac62faefbc21b3b",
  lastSyncMs: null,
  lastCheckMs: null,
  lastError: null,
  skillCount: 58,
};

describe("Skills", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.vstackSyncStatus.mockResolvedValue(VSTACK);
    api.vstackSyncNow.mockResolvedValue(VSTACK);
  });

  it("groups skills by source and search filters by name, description and trigger", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    const cabin = await screen.findByRole("list", { name: "App skills" });
    expect(
      within(cabin).getByRole("listitem", { name: "deploy-site" }),
    ).toHaveTextContent("deploy the site");
    expect(
      within(screen.getByRole("list", { name: "Project skills" })).getByRole(
        "listitem",
      ),
    ).toHaveTextContent("lint-fix");
    expect(
      screen.getByRole("list", { name: "Plugin skills" }),
    ).toBeInTheDocument();
    expect(SKILL_GROUPS.map((g) => g.label)).toContain("Built-in");
    expect(SKILL_GROUPS.map((g) => g.label)).not.toContain("Built-in (vstack)");
    expect(screen.queryByRole("list", { name: "User skills" })).toBeNull();
    expect(screen.getByRole("region", { name: "Your skills" })).toBeVisible();
    // Add skills (Library) and Advanced (Hub + Curator) are collapsed by default.
    expect(screen.getByRole("button", { name: "Add skills" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByRole("button", { name: "Advanced" })).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("region", { name: "Skills Library" })).toBeNull();
    expect(screen.queryByLabelText("Online skill search")).toBeNull();
    expect(screen.queryByLabelText("Skill curator")).toBeNull();
    expect(screen.queryByRole("button", { name: "Search online" })).toBeNull();

    const search = screen.getByLabelText("Search skills");
    await userEvent.type(search, "warnings");
    expect(names()).toEqual(["lint-fix"]);
    await userEvent.clear(search);
    await userEvent.type(search, "the site");
    expect(names()).toEqual(["deploy-site"]);
    await userEvent.clear(search);
    await userEvent.type(search, "QA-WALK");
    expect(names()).toEqual(["qa-walkthrough"]);
    await userEvent.type(search, "zzz");
    expect(names()).toEqual([]);
    expect(screen.getByText(SKILLS_NONE_MATCHED)).toBeInTheDocument();
  });

  it("lists the vstack library, keeps it read-only, and refreshes after Sync now", async () => {
    const builtins: SkillRow[] = [
      ...Array.from({ length: 68 }, (_, i) =>
        row({
          name: `skill-${String(i).padStart(2, "0")}`,
          description: "A vstack skill",
          trigger: "Use the skill.",
          source: "builtin",
          folder: "",
        }),
      ),
      row({
        name: "viper-mode",
        description: "Viper mode.",
        trigger: "Use the viper-mode skill.",
        source: "builtin",
        folder: "",
      }),
      row({
        name: "qa-walkthrough",
        description: "Ship check.",
        trigger: "Use the qa-walkthrough skill.",
        source: "builtin",
        folder: "",
      }),
      row({
        name: "arena",
        description: "Bake off designs.",
        trigger: "Use the arena skill.",
        source: "builtin",
        folder: "",
      }),
    ];
    const refreshed = builtins.map((item) =>
      item.name === "arena" ? { ...item, description: "Bake off designs. refreshed" } : item,
    );
    api.getSkills.mockResolvedValueOnce({ rows: builtins }).mockResolvedValue({ rows: refreshed });
    api.vstackSyncNow.mockResolvedValue({
      ...VSTACK,
      source: "synced",
      version: "9.9.9",
      tag: "v9.9.9",
      commit: "abcdef1234567890abcd",
      skillCount: 71,
    });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("list", { name: "Built-in" });
    const list = screen.getByRole("list", { name: "Built-in" });
    expect(within(list).getAllByRole("listitem")).toHaveLength(71);
    expect(within(list).getByRole("listitem", { name: "viper-mode" })).toHaveTextContent("Read-only.");
    expect(within(list).queryByRole("switch")).toBeNull();
    await userEvent.type(screen.getByLabelText("Search skills"), "arena");
    expect(names()).toEqual(["arena"]);
    await userEvent.click(screen.getByRole("button", { name: "Advanced" }));
    expect(await screen.findByText("bundled v1.4.0 · 11cca98b4a55 · 58 skills")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Sync now" }));
    expect(api.vstackSyncNow).toHaveBeenCalledTimes(1);
    expect(await screen.findByText("Bake off designs. refreshed")).toBeInTheDocument();
    expect(screen.getByText("synced v9.9.9 · abcdef123456 · 71 skills")).toBeInTheDocument();
  });

  it("Use hands the skill's trigger to the chat box", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    const onUse = vi.fn<(text: string) => void>();
    render(<Skills onUse={onUse} onOpenConnectors={() => {}} />);

    const deploy = await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(within(deploy).getByRole("button", { name: "Use" }));
    expect(onUse).toHaveBeenCalledWith("deploy the site");
    await userEvent.click(
      within(screen.getByRole("listitem", { name: "lint-fix" })).getByRole(
        "button",
        { name: "Use" },
      ),
    );
    expect(onUse).toHaveBeenLastCalledWith("Use the lint-fix skill.");
  });

  it("Open folder names the skill, never a path, and a skill with no folder has none", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.openSkillFolder.mockRejectedValue(
      "lint-fix isn't in the skills list any more.",
    );
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    const lint = await screen.findByRole("listitem", { name: "lint-fix" });
    await userEvent.click(
      within(lint).getByRole("button", { name: "Open folder" }),
    );
    expect(api.openSkillFolder).toHaveBeenCalledWith("project", "lint-fix");
    expect(await screen.findByRole("status")).toHaveTextContent(
      "lint-fix isn't in the skills list any more.",
    );
    const noFolder = screen.getByRole("listitem", { name: "qa-walkthrough" });
    expect(
      within(noFolder).queryByRole("button", { name: "Open folder" }),
    ).toBeNull();
  });

  it("a switch turns a skill off and back on, and an off skill has no Use", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    const offRows = ROWS.map((r) =>
      r.name === "lint-fix" ? { ...r, on: false } : r,
    );
    api.setSkillOn
      .mockResolvedValueOnce({ rows: offRows })
      .mockResolvedValueOnce({ rows: ROWS });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    const lint = await screen.findByRole("listitem", { name: "lint-fix" });
    await userEvent.click(
      within(lint).getByRole("switch", { name: "Chat can use it" }),
    );
    expect(api.setSkillOn).toHaveBeenLastCalledWith("lint-fix", false);
    const off = await screen.findByText(SKILL_OFF_NOTE);
    const offItem = screen.getByRole("listitem", { name: "lint-fix" });
    expect(offItem).toContainElement(off);
    expect(within(offItem).queryByRole("button", { name: "Use" })).toBeNull();
    expect(within(offItem).getByRole("switch")).toHaveAttribute(
      "aria-checked",
      "false",
    );

    await userEvent.click(
      within(offItem).getByRole("switch", { name: "Chat can use it" }),
    );
    expect(api.setSkillOn).toHaveBeenLastCalledWith("lint-fix", true);
    expect(
      await within(
        screen.getByRole("listitem", { name: "lint-fix" }),
      ).findByRole("button", { name: "Use" }),
    ).toBeInTheDocument();
    expect(screen.queryByText(SKILL_OFF_NOTE)).toBeNull();
  });

  it("the web app lists skills without Open folder or switches", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} remote />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    expect(screen.queryByRole("button", { name: "Open folder" })).toBeNull();
    expect(screen.queryByRole("switch")).toBeNull();
    expect(screen.getAllByRole("button", { name: "Use" })).toHaveLength(3);
  });

  it("New skill saves a name and what it should do, then lists it", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.createSkill.mockResolvedValue({
      rows: [
        ...ROWS,
        row({ name: "Clip Trimmer", description: "Trim my last game clip" }),
      ],
    });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(screen.getByRole("button", { name: "New skill" }));
    const form = screen.getByRole("form", { name: "New skill" });
    await userEvent.type(within(form).getByLabelText("Name"), "Clip Trimmer");
    await userEvent.type(
      within(form).getByLabelText("What it should do"),
      "Trim my last game clip",
    );
    await userEvent.click(
      within(form).getByRole("button", { name: "Save skill" }),
    );
    expect(api.createSkill).toHaveBeenCalledWith(
      "Clip Trimmer",
      "Trim my last game clip",
    );
    expect(
      await screen.findByRole("listitem", { name: "Clip Trimmer" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("form", { name: "New skill" })).toBeNull();
  });

  it("a New skill the shell refuses stays open with the reason", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.createSkill.mockRejectedValue("There's already a skill called tidy.");
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(screen.getByRole("button", { name: "New skill" }));
    const form = screen.getByRole("form", { name: "New skill" });
    await userEvent.type(within(form).getByLabelText("Name"), "tidy");
    await userEvent.type(
      within(form).getByLabelText("What it should do"),
      "Tidy again",
    );
    await userEvent.click(
      within(form).getByRole("button", { name: "Save skill" }),
    );
    expect(await screen.findByRole("status")).toHaveTextContent(
      "There's already a skill called tidy.",
    );
    expect(screen.getByRole("form", { name: "New skill" })).toBeInTheDocument();
  });

  it("Edit is a cabin-only button and saves the three fields", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getSkillDetail.mockResolvedValue({
      name: "deploy-site",
      description: "Ship the site",
      trigger: "deploy the site",
      instructions: "1. build\n2. ship",
    });
    const edited = ROWS.map((r) =>
      r.name === "deploy-site" ? { ...r, description: "Ship the whole site" } : r,
    );
    api.editSkill.mockResolvedValue({ rows: edited });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    const deploy = await screen.findByRole("listitem", { name: "deploy-site" });
    const lint = screen.getByRole("listitem", { name: "lint-fix" });
    expect(within(lint).queryByRole("button", { name: "Edit" })).toBeNull();
    await userEvent.click(within(deploy).getByRole("button", { name: "Edit" }));
    expect(api.getSkillDetail).toHaveBeenCalledWith("deploy-site");

    const form = await screen.findByRole("form", { name: "Edit deploy-site" });
    expect(within(form).getByLabelText("What it does")).toHaveValue(
      "Ship the site",
    );
    expect(within(form).getByLabelText("When to use it")).toHaveValue(
      "deploy the site",
    );
    expect(within(form).getByLabelText("Steps")).toHaveValue("1. build\n2. ship");
    await userEvent.clear(within(form).getByLabelText("What it does"));
    await userEvent.type(
      within(form).getByLabelText("What it does"),
      "Ship the whole site",
    );
    await userEvent.click(
      within(form).getByRole("button", { name: "Save changes" }),
    );
    expect(api.editSkill).toHaveBeenCalledWith(
      "deploy-site",
      "Ship the whole site",
      "deploy the site",
      "1. build\n2. ship",
    );
    expect(
      await screen.findByRole("listitem", { name: "deploy-site" }),
    ).toHaveTextContent("Ship the whole site");
    expect(screen.queryByRole("form", { name: "Edit deploy-site" })).toBeNull();
  });

  it("the curator switch follows the page, not app skills, and flips with no app skills", async () => {
    const noAppSkills = ROWS.filter((r) => r.source !== "cabin");
    api.getSkills.mockResolvedValue({ rows: noAppSkills, curatorEnabled: false });
    api.setSkillCuratorEnabled.mockResolvedValue({
      rows: noAppSkills,
      curatorEnabled: true,
    });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "lint-fix" });
    await userEvent.click(screen.getByRole("button", { name: "Advanced" }));
    const curator = within(screen.getByLabelText("Skill curator")).getByRole("switch");
    expect(curator).toHaveAttribute("aria-checked", "false");
    await userEvent.click(curator);
    expect(api.setSkillCuratorEnabled).toHaveBeenCalledWith(true);
    expect(
      await screen.findByText("Skill curator on."),
    ).toBeInTheDocument();
    expect(
      within(screen.getByLabelText("Skill curator")).getByRole("switch"),
    ).toHaveAttribute("aria-checked", "true");
  });

  it("row switches are disabled while a row action runs", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    let finish: (page: SkillPage) => void = () => {};
    api.setSkillOn.mockReturnValue(
      new Promise<SkillPage>((resolve) => {
        finish = resolve;
      }),
    );
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    const deploy = await screen.findByRole("listitem", { name: "deploy-site" });
    const lint = screen.getByRole("listitem", { name: "lint-fix" });
    await userEvent.click(within(deploy).getByRole("switch", { name: /Chat can use it/ }));
    expect(within(lint).getByRole("switch")).toBeDisabled();
    expect(within(deploy).getByRole("button", { name: "Archive" })).toBeDisabled();
    finish({ rows: ROWS });
    await waitFor(() => expect(within(lint).getByRole("switch")).toBeEnabled());
    expect(api.setSkillOn).toHaveBeenCalledTimes(1);
  });

  it("a double-clicked Save skill sends one request", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    let finish: (page: SkillPage) => void = () => {};
    api.createSkill.mockReturnValue(
      new Promise<SkillPage>((resolve) => {
        finish = resolve;
      }),
    );
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(screen.getByRole("button", { name: "New skill" }));
    const form = screen.getByRole("form", { name: "New skill" });
    await userEvent.type(within(form).getByLabelText("Name"), "Clip Trimmer");
    await userEvent.type(within(form).getByLabelText("What it should do"), "Trim clips");
    await userEvent.dblClick(within(form).getByRole("button", { name: "Save skill" }));
    expect(within(form).getByRole("button", { name: "Saving…" })).toBeDisabled();
    finish({ rows: [...ROWS, row({ name: "Clip Trimmer" })] });
    expect(
      await screen.findByRole("listitem", { name: "Clip Trimmer" }),
    ).toBeInTheDocument();
    expect(api.createSkill).toHaveBeenCalledTimes(1);
  });

  it("a double-clicked Save changes sends one request", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getSkillDetail.mockResolvedValue({
      name: "deploy-site",
      description: "Ship the site",
      trigger: "deploy the site",
      instructions: "1. build",
    });
    let finish: (page: SkillPage) => void = () => {};
    api.editSkill.mockReturnValue(
      new Promise<SkillPage>((resolve) => {
        finish = resolve;
      }),
    );
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    const deploy = await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(within(deploy).getByRole("button", { name: "Edit" }));
    const form = await screen.findByRole("form", { name: "Edit deploy-site" });
    await userEvent.dblClick(within(form).getByRole("button", { name: "Save changes" }));
    expect(within(form).getByRole("button", { name: "Saving…" })).toBeDisabled();
    finish({ rows: ROWS });
    await waitFor(() =>
      expect(screen.queryByRole("form", { name: "Edit deploy-site" })).toBeNull(),
    );
    expect(api.editSkill).toHaveBeenCalledTimes(1);
  });

  it("Edit opens only on the app skill when another group shares its name, and manages focus", async () => {
    api.getSkills.mockResolvedValue({
      rows: [
        row({ name: "tidy" }),
        row({ name: "tidy", source: "project", folder: "/work/.claude/skills/tidy" }),
      ],
    });
    api.getSkillDetail.mockResolvedValue({
      name: "tidy",
      description: "Tidy the repo",
      trigger: "Use the tidy skill.",
      instructions: "1. tidy",
    });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    const app = await screen.findByRole("list", { name: "App skills" });
    const edit = within(app).getByRole("button", { name: "Edit" });
    await userEvent.click(edit);
    const forms = await screen.findAllByRole("form", { name: "Edit tidy" });
    expect(forms).toHaveLength(1);
    expect(app).toContainElement(forms[0]);
    expect(within(forms[0]).getByLabelText("What it does")).toHaveFocus();
    await userEvent.click(within(forms[0]).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("form", { name: "Edit tidy" })).toBeNull();
    await waitFor(() => expect(edit).toHaveFocus());
  });

  it("Add skills says it is loading, and offers Try again when the library fails", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    let failLoad: (reason: unknown) => void = () => {};
    api.getSkillLibrary.mockReturnValueOnce(
      new Promise<SkillLibraryPage>((_resolve, reject) => {
        failLoad = reject;
      }),
    );
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(screen.getByRole("button", { name: "Add skills" }));
    expect(screen.getByText(SKILLS_LIBRARY_LOADING)).toBeInTheDocument();
    failLoad("offline");
    expect(await screen.findByText(SKILLS_LIBRARY_FAILED)).toBeInTheDocument();
    api.getSkillLibrary.mockResolvedValue({
      packs: [],
      categories: [],
      items: [
        {
          id: "meal-plan",
          name: "Meal plan",
          description: "Plan meals.",
          category: "Home & Meals",
          tags: [],
          pack: "everyday-life",
          trigger: "plan meals",
          instructions: "1. Plan.",
          pitfalls: "",
          installed: false,
        },
      ],
    });
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(
      await screen.findByRole("region", { name: "Skills Library" }),
    ).toBeInTheDocument();
    expect(screen.queryByText(SKILLS_LIBRARY_FAILED)).toBeNull();
    expect(screen.queryByText(SKILLS_LIBRARY_LOADING)).toBeNull();
  });

  it("the web app gets no New skill, no Edit, no Add skills, and no Advanced", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} remote />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    expect(screen.queryByRole("button", { name: "New skill" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Add skills" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Advanced" })).toBeNull();
    expect(screen.queryByLabelText("Online skill search")).toBeNull();
  });

  it("Online skill search stays hidden under Advanced, lists hits, and Install refreshes the page", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.searchSkillsHub.mockResolvedValue([
      {
        source: "clawhub",
        id: "find-skills",
        name: "find-skills",
        description: "Discover skills",
      },
    ]);
    const installed = row({
      name: "find-skills",
      description: "Discover skills",
      trigger: "Use the find-skills skill.",
    });
    api.installSkillsHub.mockResolvedValue({
      page: { rows: [...ROWS, installed] },
      note: "Installed find-skills. Chat can use it.",
    });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    expect(screen.queryByText(SKILLS_HUB_NOTE)).toBeNull();
    expect(SKILLS_HUB_NOTE).not.toMatch(/ClawHub|SkillsSH/i);
    await userEvent.click(screen.getByRole("button", { name: "Advanced" }));
    expect(await screen.findByText(SKILLS_HUB_NOTE)).toBeInTheDocument();
    expect(screen.getByLabelText("Skill curator")).toBeInTheDocument();
    await userEvent.type(
      screen.getByLabelText("Search online skills"),
      "find skills",
    );
    await userEvent.click(screen.getByRole("button", { name: "Search online" }));
    const hub = await screen.findByRole("list", { name: "Online skill results" });
    expect(within(hub).getByRole("listitem", { name: "find-skills" })).toHaveTextContent(
      "clawhub",
    );
    await userEvent.click(
      within(hub).getByRole("button", { name: "Install" }),
    );
    expect(api.installSkillsHub).toHaveBeenCalledWith({
      source: "clawhub",
      id: "find-skills",
      name: "find-skills",
      description: "Discover skills",
    });
    expect(
      await within(
        await screen.findByRole("list", { name: "App skills" }),
      ).findByRole("listitem", { name: "find-skills" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Online skill results" })).toBeNull();
    expect(
      screen.getByText("Installed find-skills. Chat can use it."),
    ).toBeInTheDocument();
  });

  it("says so when there are none, refreshes, and links to Connectors", async () => {
    api.getSkills
      .mockResolvedValueOnce({ rows: [] })
      .mockResolvedValueOnce({ rows: [ROWS[1]] });
    const onOpenConnectors = vi.fn();
    render(<Skills onUse={() => {}} onOpenConnectors={onOpenConnectors} />);

    expect(await screen.findByText(SKILLS_EMPTY)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect(
      await screen.findByRole("listitem", { name: "lint-fix" }),
    ).toBeInTheDocument();
    expect(api.getSkills).toHaveBeenCalledTimes(2);
    await userEvent.click(screen.getByRole("button", { name: "Connectors" }));
    expect(onOpenConnectors).toHaveBeenCalledTimes(1);
  });

  it("Skills Library browses by category, previews steps, and installs single skills and the Everyday Life Pack", async () => {
    const libraryPage: SkillLibraryPage = {
      packs: [
        {
          id: "everyday-life",
          name: "Everyday Life Pack",
          description: "Twelve practical workflows.",
          category: "Everyday Life",
          total: 2,
          installed: 0,
        },
      ],
      categories: ["Finance & Shopping", "Home & Meals"],
      items: [
        {
          id: "weekly-meal-plan",
          name: "Weekly Meal Plan",
          description: "Build a 7-day meal plan and grouped grocery list.",
          category: "Home & Meals",
          tags: ["meals", "groceries"],
          pack: "everyday-life",
          trigger: "plan meals for the week",
          instructions: "1. Gather dietary needs.\n2. Group grocery list.",
          pitfalls: "Stick to everyday staples.",
          installed: false,
        },
        {
          id: "monthly-budget-check",
          name: "Monthly Budget Check",
          description: "Group expenses into fixed needs and savings targets.",
          category: "Finance & Shopping",
          tags: ["budget", "money"],
          pack: "everyday-life",
          trigger: "review my monthly budget and spending",
          instructions: "1. Summarize numbers.\n2. Highlight top cuts.",
          pitfalls: "No investment advice.",
          installed: false,
        },
      ],
    };

    expect(filterLibrarySkills(libraryPage.items, "Home & Meals", "").map((i) => i.id)).toEqual([
      "weekly-meal-plan",
    ]);
    expect(filterLibrarySkills(libraryPage.items, "", "budget").map((i) => i.id)).toEqual([
      "monthly-budget-check",
    ]);

    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getSkillLibrary.mockResolvedValue(libraryPage);

    const installedMealRow = row({
      name: "Weekly Meal Plan",
      description: "Build a 7-day meal plan and grouped grocery list.",
      trigger: "plan meals for the week",
      category: "Home & Meals",
      pack: "everyday-life",
    });
    const afterOneLib: SkillLibraryPage = {
      ...libraryPage,
      packs: [{ ...libraryPage.packs[0], installed: 1 }],
      items: [
        { ...libraryPage.items[0], installed: true },
        libraryPage.items[1],
      ],
    };
    api.installLibrarySkill.mockResolvedValue({
      page: { rows: [...ROWS, installedMealRow] },
      library: afterOneLib,
      note: "Installed Weekly Meal Plan. Chat can use it.",
    });

    const installedBudgetRow = row({
      name: "Monthly Budget Check",
      description: "Group expenses into fixed needs and savings targets.",
      trigger: "review my monthly budget and spending",
      category: "Finance & Shopping",
      pack: "everyday-life",
    });
    const afterPackLib: SkillLibraryPage = {
      ...libraryPage,
      packs: [{ ...libraryPage.packs[0], installed: 2 }],
      items: libraryPage.items.map((item) => ({ ...item, installed: true })),
    };
    api.installLibraryPack.mockResolvedValue({
      page: { rows: [...ROWS, installedMealRow, installedBudgetRow] },
      library: afterPackLib,
      note: "Installed 1 skills from Everyday Life Pack.",
    });

    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    expect(screen.queryByRole("region", { name: "Skills Library" })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Add skills" }));
    const lib = await screen.findByRole("region", { name: "Skills Library" });
    expect(within(lib).getByText(SKILLS_LIBRARY_NOTE)).toBeInTheDocument();
    expect(within(lib).getByText(/0 of 2 installed/)).toBeInTheDocument();

    // Filter by category pill
    await userEvent.click(within(lib).getByRole("button", { name: "Home & Meals" }));
    expect(within(lib).getByRole("article", { name: "Weekly Meal Plan" })).toBeInTheDocument();
    expect(within(lib).queryByRole("article", { name: "Monthly Budget Check" })).toBeNull();

    // Reset to All and search
    await userEvent.click(within(lib).getByRole("button", { name: "All" }));
    await userEvent.type(within(lib).getByLabelText("Search Skills Library"), "grocery");
    expect(within(lib).getByRole("article", { name: "Weekly Meal Plan" })).toBeInTheDocument();
    expect(within(lib).queryByRole("article", { name: "Monthly Budget Check" })).toBeNull();
    await userEvent.clear(within(lib).getByLabelText("Search Skills Library"));

    // Preview steps and pitfalls
    const mealCard = within(lib).getByRole("article", { name: "Weekly Meal Plan" });
    await userEvent.click(within(mealCard).getByRole("button", { name: "Preview" }));
    expect(within(mealCard).getByText(/Stick to everyday staples/)).toBeInTheDocument();

    // Install single skill
    await userEvent.click(within(mealCard).getByRole("button", { name: "Install" }));
    expect(api.installLibrarySkill).toHaveBeenCalledWith("weekly-meal-plan");
    expect(
      await screen.findByText("Installed Weekly Meal Plan. Chat can use it."),
    ).toBeInTheDocument();
    expect(within(lib).getByText(/1 of 2 installed/)).toBeInTheDocument();

    // Install rest of pack
    await userEvent.click(within(lib).getByRole("button", { name: "Install pack" }));
    expect(api.installLibraryPack).toHaveBeenCalledWith("everyday-life");
    expect(
      await within(lib).findByRole("button", { name: "Pack installed" }),
    ).toBeDisabled();
  });

  it("Save skill stays off until both the name and what it does are filled in", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(screen.getByRole("button", { name: "New skill" }));
    const form = screen.getByRole("form", { name: "New skill" });
    const save = within(form).getByRole("button", { name: "Save skill" });
    expect(save).toBeDisabled();
    await userEvent.type(within(form).getByLabelText("Name"), "Clip Trimmer");
    expect(save).toBeDisabled();
    await userEvent.type(within(form).getByLabelText("What it should do"), "   ");
    expect(save).toBeDisabled();
    await userEvent.type(within(form).getByLabelText("What it should do"), "Trim clips");
    expect(save).toBeEnabled();
  });

  it("a failed Skills Hub search shows only the error, not a no-match line or old hits", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.searchSkillsHub
      .mockResolvedValueOnce([
        { source: "clawhub", id: "a", name: "a-skill", description: "" },
      ])
      .mockRejectedValueOnce("Couldn't reach ClawHub: offline");
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(screen.getByRole("button", { name: "Advanced" }));
    await userEvent.type(screen.getByLabelText("Search online skills"), "a");
    await userEvent.click(screen.getByRole("button", { name: "Search online" }));
    await screen.findByRole("list", { name: "Online skill results" });
    await userEvent.click(screen.getByRole("button", { name: "Search online" }));
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Couldn't reach ClawHub: offline",
    );
    expect(screen.queryByText("No online skills matched that search.")).toBeNull();
    expect(screen.queryByRole("list", { name: "Online skill results" })).toBeNull();
  });

  it("an install in flight says Installing… on that button only, and a hub install refreshes the library", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getSkillLibrary.mockResolvedValue({
      packs: [],
      categories: ["Home & Meals"],
      items: [
        {
          id: "weekly-meal-plan",
          name: "Weekly Meal Plan",
          description: "Plan meals.",
          category: "Home & Meals",
          tags: [],
          pack: "everyday-life",
          trigger: "plan meals",
          instructions: "1. Plan.",
          pitfalls: "",
          installed: false,
        },
      ],
    });
    api.searchSkillsHub.mockResolvedValue([
      { source: "clawhub", id: "a", name: "a-skill", description: "" },
      { source: "clawhub", id: "b", name: "b-skill", description: "" },
    ]);
    let finish: (value: SkillsHubInstall) => void = () => {};
    api.installSkillsHub.mockReturnValue(
      new Promise<SkillsHubInstall>((resolve) => {
        finish = resolve;
      }),
    );
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(screen.getByRole("button", { name: "Advanced" }));
    await userEvent.type(screen.getByLabelText("Search online skills"), "skill");
    await userEvent.click(screen.getByRole("button", { name: "Search online" }));
    const hub = await screen.findByRole("list", { name: "Online skill results" });
    await userEvent.click(
      within(within(hub).getByRole("listitem", { name: "a-skill" })).getByRole(
        "button",
      ),
    );
    expect(
      within(within(hub).getByRole("listitem", { name: "a-skill" })).getByRole(
        "button",
      ),
    ).toHaveTextContent("Installing…");
    expect(
      within(within(hub).getByRole("listitem", { name: "b-skill" })).getByRole(
        "button",
      ),
    ).toHaveTextContent("Install");
    expect(
      within(within(hub).getByRole("listitem", { name: "b-skill" })).getByRole(
        "button",
      ),
    ).toBeDisabled();
    expect(api.getSkillLibrary).toHaveBeenCalledTimes(1);

    finish({ page: { rows: ROWS }, note: "Installed a-skill. Chat can use it." });
    expect(
      await screen.findByText("Installed a-skill. Chat can use it."),
    ).toBeInTheDocument();
    expect(api.getSkillLibrary).toHaveBeenCalledTimes(2);
  });

  it("says when the Skills Library can't load, and Refresh brings it back", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getSkillLibrary
      .mockRejectedValueOnce("offline")
      .mockResolvedValueOnce({
        packs: [],
        categories: ["Home & Meals"],
        items: [
          {
            id: "weekly-meal-plan",
            name: "Weekly Meal Plan",
            description: "Plan meals.",
            category: "Home & Meals",
            tags: [],
            pack: "everyday-life",
            trigger: "plan meals",
            instructions: "1. Plan.",
            pitfalls: "",
            installed: false,
          },
        ],
      });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(screen.getByRole("button", { name: "Add skills" }));
    expect(await screen.findByText(SKILLS_LIBRARY_FAILED)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Refresh" }));
    expect(
      await screen.findByRole("region", { name: "Skills Library" }),
    ).toBeInTheDocument();
    expect(screen.queryByText(SKILLS_LIBRARY_FAILED)).toBeNull();
  });

  it("archiving a skill closes its open Edit form, and Restore doesn't bring it back", async () => {
    const archivedRow = { ...ROWS[0], archived: true };
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getSkillDetail.mockResolvedValue({
      name: "deploy-site",
      description: "Ship the site",
      trigger: "deploy the site",
      instructions: "1. build",
    });
    api.archiveSkill.mockResolvedValue({ rows: [archivedRow, ...ROWS.slice(1)] });
    api.restoreSkill.mockResolvedValue({ rows: ROWS });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    const deploy = await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(within(deploy).getByRole("button", { name: "Edit" }));
    await screen.findByRole("form", { name: "Edit deploy-site" });
    await userEvent.click(within(deploy).getByRole("button", { name: "Archive" }));
    expect(api.archiveSkill).toHaveBeenCalledWith("deploy-site");
    await userEvent.click(await screen.findByRole("button", { name: "Restore" }));
    expect(api.restoreSkill).toHaveBeenCalledWith("deploy-site");
    await screen.findByRole("listitem", { name: "deploy-site" });
    expect(screen.queryByRole("form", { name: "Edit deploy-site" })).toBeNull();
  });

  it("removes one Chat skill with no confirm, lists it under Removed, and restores just that one", async () => {
    const chatRows = [
      row({ name: "summarize", description: "Summarize: short.", trigger: "/summarize", source: "chat", folder: "" }),
      row({ name: "brainstorm", description: "Brainstorm: ideas.", trigger: "/brainstorm", source: "chat", folder: "" }),
    ];
    const afterRemove = [{ ...chatRows[0], on: false, removed: true }, chatRows[1]];
    api.getSkills.mockResolvedValue({ rows: chatRows });
    api.removeChatSkill.mockResolvedValue({ rows: afterRemove });
    api.restoreChatSkill.mockResolvedValue({ rows: chatRows });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);

    const summarize = await screen.findByRole("listitem", { name: "summarize" });
    expect(within(summarize).queryByRole("checkbox")).toBeNull();
    expect(screen.queryByRole("button", { name: /remove all|restore all/i })).toBeNull();
    await userEvent.click(within(summarize).getByRole("button", { name: "Remove" }));
    expect(api.removeChatSkill).toHaveBeenCalledWith("summarize");
    expect(screen.queryByRole("dialog")).toBeNull();

    const removed = await screen.findByRole("list", { name: "Removed Chat skills" });
    expect(within(removed).getAllByRole("listitem").map((i) => i.getAttribute("aria-label"))).toEqual(["summarize"]);
    expect(screen.getAllByRole("listitem", { name: "brainstorm" })).toHaveLength(1);
    await userEvent.click(within(removed).getByRole("button", { name: "Restore" }));
    expect(api.restoreChatSkill).toHaveBeenCalledWith("summarize");
    expect(api.restoreSkill).not.toHaveBeenCalled();
    expect(await screen.findByRole("listitem", { name: "summarize" })).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Removed Chat skills" })).toBeNull();
  });

  it("hides Remove on Chat skills in remote web mode", async () => {
    api.getSkills.mockResolvedValue({
      rows: [row({ name: "summarize", source: "chat", folder: "", trigger: "/summarize" })],
    });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} remote />);
    await screen.findByRole("listitem", { name: "summarize" });
    expect(screen.queryByRole("button", { name: "Remove" })).toBeNull();
  });

  it("hides Skills Library in remote web mode", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} remote />);
    await screen.findByRole("listitem", { name: "deploy-site" });
    expect(screen.queryByRole("region", { name: "Skills Library" })).toBeNull();
    expect(api.getSkillLibrary).not.toHaveBeenCalled();
  });

  it("links field hints via aria-describedby outside label, keeps Refresh quiet, and closes New skill on Escape", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);
    await screen.findByRole("listitem", { name: "deploy-site" });
    expect(screen.getByRole("button", { name: "Refresh" })).toHaveClass("quiet");

    await userEvent.click(screen.getByRole("button", { name: "New skill" }));
    const form = screen.getByRole("form", { name: "New skill" });
    const nameInput = within(form).getByLabelText("Name");
    const whatInput = within(form).getByLabelText("What it should do");
    expect(nameInput).toHaveFocus();
    expect(nameInput).toHaveAccessibleDescription("A few words, like Clip trimmer.");
    expect(whatInput).toHaveAccessibleDescription("In your own words. You can add steps after with Edit.");

    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("form", { name: "New skill" })).toBeNull();
  });

  it("browses unified store, enforces safety/disk guards, installs, updates, rolls back, and removes", async () => {
    const mealStore: StoreCatalogItem = {
      id: "weekly-meal-plan",
      kind: "skill",
      name: "Weekly Meal Plan",
      description: "Build a 7-day meal plan and grouped grocery list.",
      version: "1.1.0",
      license: "MIT",
      sizeBytes: 4096,
      sizeLabel: "4 KB",
      minTier: "T0",
      category: "Home & Meals",
      tags: ["meals"],
      author: "Nyx Agent",
      skills: [],
      safetyStatus: "verified",
      safetyNote: "Verified safe",
      installed: false,
      updateAvailable: false,
      canRollback: false,
      diskBlocked: false,
    };
    const docsPack: StoreCatalogItem = {
      id: "offline-rust-docs",
      kind: "knowledge_pack",
      name: "Rust Handbook Pack",
      description: "Offline reference answers for local coding help.",
      version: "2.0.0",
      license: "Apache-2.0",
      sizeBytes: 5 * 1024 * 1024,
      sizeLabel: "5.0 MB",
      minTier: "T1",
      category: "Developer",
      tags: ["rust", "offline"],
      author: "Nyx Agent",
      skills: [],
      safetyStatus: "verified",
      safetyNote: "Verified safe",
      installed: true,
      installedVersion: "1.9.0",
      updateAvailable: true,
      canRollback: true,
      diskBlocked: false,
    };
    const blockedSkill: StoreCatalogItem = {
      id: "unsafe-helper",
      kind: "skill",
      name: "Unsafe Helper",
      description: "Suspicious item that should never activate.",
      version: "1.0.0",
      license: "MIT",
      sizeBytes: 1024,
      sizeLabel: "1 KB",
      minTier: "T0",
      category: "Utilities",
      tags: [],
      author: "Unknown",
      skills: [],
      safetyStatus: "blocked",
      safetyNote: "Hidden unicode characters found in instructions.",
      installed: false,
      updateAvailable: false,
      canRollback: false,
      diskBlocked: false,
    };
    const initialStore: StoreCatalogPage = {
      catalogVersion: 2,
      freeDiskMb: 4096,
      categories: ["Developer", "Home & Meals", "Utilities"],
      tiers: ["T0", "T1"],
      items: [mealStore, docsPack, blockedSkill],
    };
    const quarantinedRow = row({
      name: "unsafe-local",
      description: "Quarantined local skill",
      on: false,
      quarantined: "Quarantined: prompt override text detected.",
    });

    api.getSkills.mockResolvedValue({ rows: [...ROWS, quarantinedRow] });
    api.getStoreCatalog.mockResolvedValue(initialStore);
    api.installStoreItem.mockResolvedValue({
      page: { rows: [...ROWS, quarantinedRow] },
      library: { packs: [], categories: [], items: [] },
      store: {
        ...initialStore,
        items: [{ ...mealStore, installed: true, installedVersion: "1.1.0", canRollback: true }, docsPack, blockedSkill],
      },
      note: "Installed Weekly Meal Plan. Chat can use it.",
    });
    api.rollbackStoreItem.mockResolvedValue({
      page: { rows: [...ROWS, quarantinedRow] },
      library: { packs: [], categories: [], items: [] },
      store: {
        ...initialStore,
        items: [mealStore, { ...docsPack, installedVersion: "1.9.0", updateAvailable: true }, blockedSkill],
      },
      note: "Rolled back Rust Handbook Pack to 1.9.0.",
    });
    api.removeStoreItem.mockResolvedValue({
      page: { rows: [...ROWS, quarantinedRow] },
      library: { packs: [], categories: [], items: [] },
      store: {
        ...initialStore,
        items: [mealStore, docsPack, blockedSkill],
      },
      note: "Removed Weekly Meal Plan.",
    });

    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);
    const storeSection = await screen.findByRole("region", { name: "Skill & pack store" });

    // Quarantined skill in Your skills shows Blocked badge and keeps toggle disabled.
    const qItem = screen.getByRole("listitem", { name: "unsafe-local" });
    expect(within(qItem).getByText("Blocked")).toBeInTheDocument();
    expect(within(qItem).getByText(/prompt override text detected/i)).toBeInTheDocument();
    expect(within(qItem).getByRole("switch", { name: "Chat can use it" })).toBeDisabled();

    // Quarantined item in Store shows Blocked badge + reason with zero Install button.
    const blockedCard = within(storeSection).getByRole("article", { name: "Unsafe Helper" });
    expect(within(blockedCard).getByText("Blocked")).toBeInTheDocument();
    expect(within(blockedCard).getByText("Hidden unicode characters found in instructions.")).toBeInTheDocument();
    expect(within(blockedCard).queryByRole("button", { name: "Install" })).toBeNull();

    // Size, SPDX license, Tier, and Verified safe badges are displayed.
    const mealCard = within(storeSection).getByRole("article", { name: "Weekly Meal Plan" });
    expect(within(mealCard).getByText("4 KB")).toBeInTheDocument();
    expect(within(mealCard).getByText("MIT")).toBeInTheDocument();
    expect(within(mealCard).getByText("Verified safe")).toBeInTheDocument();

    // Filter by tier T1 -> only Rust Handbook Pack shown.
    await userEvent.click(within(storeSection).getByRole("button", { name: "T1" }));
    expect(within(storeSection).getByRole("article", { name: "Rust Handbook Pack" })).toBeInTheDocument();
    expect(within(storeSection).queryByRole("article", { name: "Weekly Meal Plan" })).toBeNull();

    // Roll back knowledge pack in one click.
    const docsCard = within(storeSection).getByRole("article", { name: "Rust Handbook Pack" });
    await userEvent.click(within(docsCard).getByRole("button", { name: "Roll back" }));
    expect(api.rollbackStoreItem).toHaveBeenCalledWith("offline-rust-docs");
    expect(await screen.findByText("Rolled back Rust Handbook Pack to 1.9.0.")).toBeInTheDocument();

    // Clear tier filter, install Weekly Meal Plan, then remove it after confirm.
    await userEvent.click(within(storeSection).getByRole("button", { name: "All tiers" }));
    await userEvent.click(
      within(within(storeSection).getByRole("article", { name: "Weekly Meal Plan" })).getByRole("button", { name: "Install" }),
    );
    expect(api.installStoreItem).toHaveBeenCalledWith("weekly-meal-plan");
    expect(await screen.findByText("Installed Weekly Meal Plan. Chat can use it.")).toBeInTheDocument();

    await userEvent.click(
      within(within(storeSection).getByRole("article", { name: "Weekly Meal Plan" })).getByRole("button", { name: "Remove" }),
    );
    expect(api.removeStoreItem).not.toHaveBeenCalled();
    const ask = within(
      within(storeSection).getByRole("article", { name: "Weekly Meal Plan" }),
    ).getByRole("group", { name: "Remove Weekly Meal Plan?" });
    await userEvent.click(within(ask).getByRole("button", { name: "Remove" }));
    expect(api.removeStoreItem).toHaveBeenCalledWith("weekly-meal-plan");
    expect(await screen.findByText("Removed Weekly Meal Plan.")).toBeInTheDocument();
  });

  it("lists pack contents before install in Store and Library", async () => {
    const storePack: StoreCatalogItem = {
      id: "everyday-life",
      kind: "skill_pack",
      name: "Everyday Life Pack",
      description: "Practical everyday workflows.",
      version: "1.1.0",
      license: "Apache-2.0",
      sizeBytes: 8192,
      sizeLabel: "8 KB",
      minTier: "T0",
      category: "Everyday Life",
      tags: ["meals"],
      author: "Nyx Agent",
      skills: ["weekly-meal-plan", "pantry-recipe-finder"],
      safetyStatus: "verified",
      safetyNote: "Verified safe",
      installed: false,
      updateAvailable: false,
      canRollback: false,
      diskBlocked: false,
    };
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getStoreCatalog.mockResolvedValue({
      catalogVersion: 2,
      freeDiskMb: 4096,
      categories: ["Everyday Life"],
      tiers: ["T0"],
      items: [storePack],
    });
    api.getSkillLibrary.mockResolvedValue({
      packs: [
        {
          id: "everyday-life",
          name: "Everyday Life Pack",
          description: "Twelve practical workflows.",
          category: "Everyday Life",
          total: 2,
          installed: 0,
        },
      ],
      categories: ["Home & Meals"],
      items: [
        {
          id: "weekly-meal-plan",
          name: "Weekly Meal Plan",
          description: "Build a 7-day meal plan and grouped grocery list.",
          category: "Home & Meals",
          tags: ["meals"],
          pack: "everyday-life",
          trigger: "plan meals for the week",
          instructions: "1. Gather dietary needs.",
          pitfalls: "Stick to everyday staples.",
          installed: false,
        },
        {
          id: "monthly-budget-check",
          name: "Monthly Budget Check",
          description: "Group expenses into fixed needs and savings targets.",
          category: "Finance & Shopping",
          tags: ["budget"],
          pack: "everyday-life",
          trigger: "review my monthly budget",
          instructions: "1. Summarize numbers.",
          pitfalls: "No investment advice.",
          installed: false,
        },
      ],
    });

    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);
    const storeSection = await screen.findByRole("region", { name: "Skill & pack store" });
    const storeCard = within(storeSection).getByRole("article", { name: "Everyday Life Pack" });
    expect(within(storeCard).getByRole("button", { name: "Install" })).toBeInTheDocument();
    const storeContents = within(storeCard).getByText("What's included (2)").closest("details");
    expect(storeContents).not.toHaveAttribute("open");
    await userEvent.click(within(storeCard).getByText("What's included (2)"));
    expect(storeContents).toHaveAttribute("open");
    expect(within(storeCard).getByText("weekly-meal-plan")).toBeInTheDocument();
    expect(within(storeCard).getByText("pantry-recipe-finder")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Add skills" }));
    const lib = await screen.findByRole("region", { name: "Skills Library" });
    const packCard = lib.querySelector('[aria-label="Everyday Life Pack"]');
    expect(packCard).toBeTruthy();
    const pack = packCard as HTMLElement;
    expect(within(pack).getByRole("button", { name: "Install pack" })).toBeInTheDocument();
    const libContents = within(pack).getByText("What's included (2)").closest("details");
    expect(libContents).not.toHaveAttribute("open");
    await userEvent.click(within(pack).getByText("What's included (2)"));
    expect(libContents).toHaveAttribute("open");
    expect(within(pack).getByText("Weekly Meal Plan")).toBeInTheDocument();
    expect(within(pack).getByText("Monthly Budget Check")).toBeInTheDocument();
  });

  it("asks before Store Remove, and Cancel keeps the item", async () => {
    const mealStore: StoreCatalogItem = {
      id: "weekly-meal-plan",
      kind: "skill",
      name: "Weekly Meal Plan",
      description: "Build a 7-day meal plan and grouped grocery list.",
      version: "1.1.0",
      license: "MIT",
      sizeBytes: 4096,
      sizeLabel: "4 KB",
      minTier: "T0",
      category: "Home & Meals",
      tags: ["meals"],
      author: "Nyx Agent",
      skills: [],
      safetyStatus: "verified",
      safetyNote: "Verified safe",
      installed: true,
      installedVersion: "1.1.0",
      updateAvailable: false,
      canRollback: false,
      diskBlocked: false,
    };
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getStoreCatalog.mockResolvedValue({
      catalogVersion: 2,
      freeDiskMb: 4096,
      categories: ["Home & Meals"],
      tiers: ["T0"],
      items: [mealStore],
    });

    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);
    const storeSection = await screen.findByRole("region", { name: "Skill & pack store" });
    const mealCard = within(storeSection).getByRole("article", { name: "Weekly Meal Plan" });
    await userEvent.click(within(mealCard).getByRole("button", { name: "Remove" }));
    expect(api.removeStoreItem).not.toHaveBeenCalled();
    const ask = within(mealCard).getByRole("group", { name: "Remove Weekly Meal Plan?" });
    await userEvent.click(within(ask).getByRole("button", { name: "Cancel" }));
    expect(api.removeStoreItem).not.toHaveBeenCalled();
    expect(within(mealCard).queryByRole("group", { name: "Remove Weekly Meal Plan?" })).toBeNull();
    expect(within(mealCard).getByRole("button", { name: "Remove" })).toBeEnabled();
    expect(within(mealCard).getByText("Installed v1.1.0")).toBeInTheDocument();
  });

  it("disables store install when disk headroom guard triggers and hides store in remote mode", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getStoreCatalog.mockResolvedValue({
      catalogVersion: 2,
      freeDiskMb: 18,
      categories: ["Developer"],
      tiers: ["T1"],
      items: [
        {
          id: "offline-rust-docs",
          kind: "knowledge_pack",
          name: "Rust Handbook Pack",
          description: "Offline coding pack.",
          version: "2.0.0",
          license: "Apache-2.0",
          sizeBytes: 10 * 1024 * 1024,
          sizeLabel: "10.0 MB",
          minTier: "T1",
          category: "Developer",
          tags: [],
          author: "Nyx Agent",
          skills: [],
          safetyStatus: "verified",
          safetyNote: "Verified safe",
          installed: false,
          updateAvailable: false,
          canRollback: false,
          diskBlocked: true,
          diskReason: "Not enough free disk space. Needs at least 74 MB free to stay smooth, and 18 MB is available.",
        },
      ],
    });
    const { unmount } = render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);
    const storeSection = await screen.findByRole("region", { name: "Skill & pack store" });
    expect(within(storeSection).getByText("18 MB free")).toBeInTheDocument();
    const card = within(storeSection).getByRole("article", { name: "Rust Handbook Pack" });
    expect(within(card).getByText(/Needs at least 74 MB free/i)).toBeInTheDocument();
    expect(within(card).getByRole("button", { name: "Install" })).toBeDisabled();
    unmount();

    api.getStoreCatalog.mockClear();
    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} remote />);
    await screen.findByRole("listitem", { name: "deploy-site" });
    expect(screen.queryByRole("region", { name: "Skill & pack store" })).toBeNull();
    expect(api.getStoreCatalog).not.toHaveBeenCalled();
  });

  it("offers Clear search, Clear filters, and store Try again recovery actions", async () => {
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getStoreCatalog
      .mockRejectedValueOnce(new Error("store offline"))
      .mockResolvedValueOnce({
        catalogVersion: 2,
        freeDiskMb: 2048,
        categories: ["Developer"],
        tiers: ["T0"],
        items: [
          {
            id: "dev-helper",
            kind: "skill",
            name: "Dev Helper",
            description: "Inspect git diffs cleanly.",
            version: "1.0.0",
            license: "MIT",
            sizeBytes: 2048,
            sizeLabel: "2 KB",
            minTier: "T0",
            category: "Developer",
            tags: [],
            author: "Nyx Agent",
            skills: [],
            safetyStatus: "verified",
            safetyNote: "Verified safe",
            installed: false,
            updateAvailable: false,
            canRollback: false,
            diskBlocked: false,
          },
        ],
      });

    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);
    await screen.findByRole("listitem", { name: "deploy-site" });

    // Skills search empty state offers Clear search.
    const skillSearch = screen.getByRole("searchbox", { name: "Search skills" });
    await userEvent.type(skillSearch, "no-such-skill");
    expect(screen.getByText(SKILLS_NONE_MATCHED)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Clear search" }));
    expect(skillSearch).toHaveValue("");
    expect(screen.getByRole("listitem", { name: "deploy-site" })).toBeInTheDocument();

    // Store failure offers Try again and loads catalog on retry.
    const failedRegion = await screen.findByRole("region", { name: "Skill & pack store" });
    expect(within(failedRegion).getByText(/couldn't load/i)).toBeInTheDocument();
    await userEvent.click(within(failedRegion).getByRole("button", { name: "Try again" }));
    const loadedRegion = await screen.findByRole("region", { name: "Skill & pack store" });
    expect(within(loadedRegion).getByRole("article", { name: "Dev Helper" })).toBeInTheDocument();

    // Filtered-empty store offers Clear filters.
    await userEvent.type(within(loadedRegion).getByRole("searchbox", { name: "Search store" }), "zzz");
    expect(within(loadedRegion).getByText("No store items matched that filter.")).toBeInTheDocument();
    await userEvent.click(within(loadedRegion).getByRole("button", { name: "Clear filters" }));
    expect(within(loadedRegion).getByRole("article", { name: "Dev Helper" })).toBeInTheDocument();
  });

  it("searching an uninstalled Store skill offers a jump to filtered Store results", async () => {
    const scrollIntoView = vi.fn();
    HTMLElement.prototype.scrollIntoView = scrollIntoView;
    api.getSkills.mockResolvedValue({ rows: ROWS });
    api.getStoreCatalog.mockResolvedValue({
      catalogVersion: 2,
      freeDiskMb: 2048,
      categories: ["Developer"],
      tiers: ["T0"],
      items: [
        {
          id: "night-desk-notes",
          kind: "skill",
          name: "Night Desk Notes",
          description: "Capture late notes.",
          version: "1.0.0",
          license: "MIT",
          sizeBytes: 1024,
          sizeLabel: "1 KB",
          minTier: "T0",
          category: "Developer",
          tags: [],
          author: "Nyx Agent",
          skills: [],
          safetyStatus: "verified",
          safetyNote: "Verified safe",
          installed: false,
          updateAvailable: false,
          canRollback: false,
          diskBlocked: false,
        },
      ],
    });

    render(<Skills onUse={() => {}} onOpenConnectors={() => {}} />);
    await screen.findByRole("listitem", { name: "deploy-site" });
    await screen.findByRole("region", { name: "Skill & pack store" });

    const skillSearch = screen.getByRole("searchbox", { name: "Search skills" });
    await userEvent.type(skillSearch, "Night Desk");
    expect(screen.getByText(SKILLS_NONE_MATCHED)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "1 matching in Store" })).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "1 matching in Store" }));
    const store = screen.getByRole("region", { name: "Skill & pack store" });
    expect(within(store).getByRole("searchbox", { name: "Search store" })).toHaveValue(
      "Night Desk",
    );
    expect(within(store).getByRole("article", { name: "Night Desk Notes" })).toBeInTheDocument();
    expect(scrollIntoView).toHaveBeenCalled();

    await userEvent.clear(skillSearch);
    await userEvent.type(skillSearch, "no-such-skill");
    expect(screen.getByText(SKILLS_NONE_MATCHED)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /matching in Store/ })).toBeNull();
  });

  it("Library hides Use for an off or quarantined installed skill", async () => {
    const onUse = vi.fn<(text: string) => void>();
    api.getSkills.mockResolvedValue({
      rows: [
        ...ROWS,
        row({
          name: "weekly-meal-plan",
          description: "Plan meals.",
          trigger: "plan meals for the week",
          on: true,
        }),
        row({
          name: "monthly-budget-check",
          description: "Review spending.",
          trigger: "review my monthly budget and spending",
          on: false,
        }),
        row({
          name: "unsafe-notes",
          description: "Blocked notes skill.",
          trigger: "take unsafe notes",
          on: false,
          quarantined: "Quarantined: prompt override text detected.",
        }),
      ],
    });
    api.getSkillLibrary.mockResolvedValue({
      packs: [],
      categories: ["Home & Meals", "Finance & Shopping"],
      items: [
        {
          id: "weekly-meal-plan",
          name: "Weekly Meal Plan",
          description: "Plan meals.",
          category: "Home & Meals",
          tags: [],
          pack: "everyday-life",
          trigger: "plan meals for the week",
          instructions: "1. Plan.",
          pitfalls: "",
          installed: true,
        },
        {
          id: "monthly-budget-check",
          name: "Monthly Budget Check",
          description: "Review spending.",
          category: "Finance & Shopping",
          tags: [],
          pack: "everyday-life",
          trigger: "review my monthly budget and spending",
          instructions: "1. Review.",
          pitfalls: "",
          installed: true,
        },
        {
          id: "unsafe-notes",
          name: "Unsafe Notes",
          description: "Blocked notes skill.",
          category: "Home & Meals",
          tags: [],
          pack: "everyday-life",
          trigger: "take unsafe notes",
          instructions: "1. Note.",
          pitfalls: "",
          installed: true,
        },
      ],
    });

    render(<Skills onUse={onUse} onOpenConnectors={() => {}} />);
    await screen.findByRole("listitem", { name: "deploy-site" });
    await userEvent.click(screen.getByRole("button", { name: "Add skills" }));
    const lib = await screen.findByRole("region", { name: "Skills Library" });

    const meal = within(lib).getByRole("article", { name: "Weekly Meal Plan" });
    await userEvent.click(within(meal).getByRole("button", { name: "Use" }));
    expect(onUse).toHaveBeenCalledWith("plan meals for the week");

    const budget = within(lib).getByRole("article", { name: "Monthly Budget Check" });
    expect(within(budget).queryByRole("button", { name: "Use" })).toBeNull();
    expect(within(budget).getByText("Turned off")).toBeInTheDocument();

    const blocked = within(lib).getByRole("article", { name: "Unsafe Notes" });
    expect(within(blocked).queryByRole("button", { name: "Use" })).toBeNull();
    expect(within(blocked).getByText("Blocked")).toBeInTheDocument();
  });
});
