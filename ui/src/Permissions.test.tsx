import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { HubSendGrant, PermissionPage, RuleKind } from "./api";

const api = vi.hoisted(() => ({
  getPermissions: vi.fn<() => Promise<PermissionPage>>(),
  addPermissionRule: vi.fn<(rule: string, kind: RuleKind) => Promise<PermissionPage>>(),
  removePermissionRule: vi.fn<(index: number, rule: string) => Promise<PermissionPage>>(),
  forgetGrant: vi.fn<(command: string) => Promise<PermissionPage>>(),
  getHubSendGrant: vi.fn<() => Promise<HubSendGrant>>(),
  allowHubSendEveryTime: vi.fn<() => Promise<HubSendGrant>>(),
  askHubSendEachTime: vi.fn<() => Promise<HubSendGrant>>(),
}));

vi.mock("./api", () => api);

import { ASK_EACH_TIME, ALLOW_EVERY_TIME, HUB_GRANT_NOTE, Permissions, RULES_NOTE, UNTRUSTED_RULES } from "./Permissions";

const EMPTY: PermissionPage = { rules: [], imported: [], grants: [], folderTrusted: false };
const HUB_ASK: HubSendGrant = { everyTime: false, status: "" };
const HUB_ALLOW: HubSendGrant = {
  everyTime: true,
  status: "Allowed every time. /sync and /inhabit send until you choose Off.",
};

describe("Permissions", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.getHubSendGrant.mockResolvedValue(HUB_ASK);
  });

  it("adds a deny rule and removes it by its place in the list", async () => {
    api.getPermissions.mockResolvedValue(EMPTY);
    const one: PermissionPage = { ...EMPTY, rules: [{ action: "deny", rule: "WebFetch(domain:example.com)" }] };
    api.addPermissionRule.mockResolvedValue(one);
    api.removePermissionRule.mockResolvedValue(EMPTY);
    render(<Permissions />);
    expect(await screen.findByText("No saved rules.")).toBeVisible();
    expect(screen.getByText(RULES_NOTE)).toBeVisible();

    await userEvent.click(screen.getByRole("button", { name: "Deny" }));
    expect(screen.getByRole("button", { name: "Deny" })).toHaveAttribute("aria-pressed", "true");
    const box = screen.getByLabelText("Rule");
    await userEvent.type(box, "WebFetch(domain:example.com){Enter}");
    expect(api.addPermissionRule).toHaveBeenCalledWith("WebFetch(domain:example.com)", "deny");
    expect(box).toHaveValue("");
    expect(screen.getByRole("status")).toHaveTextContent("Saved: Deny WebFetch(domain:example.com).");

    const saved = within(screen.getByRole("list", { name: "Saved rules" }));
    await userEvent.click(
      within(saved.getByRole("listitem", { name: "Deny WebFetch(domain:example.com)" })).getByRole("button", {
        name: "Remove",
      }),
    );
    expect(api.removePermissionRule).toHaveBeenCalledWith(0, "WebFetch(domain:example.com)");
    expect(screen.getByText("No saved rules.")).toBeVisible();
  });

  it("keeps the typed rule and shows why when it is refused, and lists project rules read only", async () => {
    api.getPermissions.mockResolvedValue({ ...EMPTY, imported: [{ action: "allow", rule: "Bash(npm test)" }] });
    api.addPermissionRule.mockRejectedValue("That rule could not be read: unknown tool prefix: Nope.");
    render(<Permissions />);
    const project = within(await screen.findByRole("list", { name: "Project rules" }));
    expect(project.getByRole("listitem", { name: "Allow Bash(npm test)" })).toBeVisible();
    expect(project.queryByRole("button")).toBeNull();
    expect(screen.getByText(`From .claude/settings.json. Read only. ${UNTRUSTED_RULES}`)).toBeVisible();

    const box = screen.getByLabelText("Rule");
    await userEvent.type(box, "Nope(x){Enter}");
    expect(box).toHaveValue("Nope(x)");
    expect(screen.getByRole("status")).toHaveTextContent(
      "That rule could not be read: unknown tool prefix: Nope.",
    );
  });

  it("drops the trust note once the folder is trusted", async () => {
    api.getPermissions.mockResolvedValue({
      ...EMPTY,
      folderTrusted: true,
      imported: [{ action: "allow", rule: "Bash(npm test)" }],
    });
    render(<Permissions />);
    expect(await screen.findByText("From .claude/settings.json. Read only.")).toBeVisible();
    expect(screen.queryByText(new RegExp(UNTRUSTED_RULES))).toBeNull();
  });

  it("offers Allow and Deny only, and still shows and removes an Ask rule saved before", async () => {
    const old: PermissionPage = { ...EMPTY, rules: [{ action: "ask", rule: "Bash(git push *)" }] };
    api.getPermissions.mockResolvedValue(old);
    api.removePermissionRule.mockResolvedValue(EMPTY);
    render(<Permissions />);
    const saved = within(await screen.findByRole("list", { name: "Saved rules" }));
    const row = saved.getByRole("listitem", { name: "Ask Bash(git push *)" });
    const kinds = within(screen.getByRole("group", { name: "Rule action" }));
    expect(kinds.getAllByRole("button").map((b) => b.textContent)).toEqual(["Allow", "Deny"]);
    await userEvent.click(within(row).getByRole("button", { name: "Remove" }));
    expect(api.removePermissionRule).toHaveBeenCalledWith(0, "Bash(git push *)");
    expect(screen.getByText("No saved rules.")).toBeVisible();
  });

  it("shows remembered commands only while some are left, and removes them", async () => {
    api.getPermissions.mockResolvedValue({ ...EMPTY, grants: ["cargo build"] });
    api.forgetGrant.mockResolvedValue(EMPTY);
    render(<Permissions />);
    const grants = within(await screen.findByRole("list", { name: "Remembered commands" }));
    expect(screen.queryByLabelText("Command")).toBeNull();
    expect(screen.queryByRole("button", { name: "Remember" })).toBeNull();
    await userEvent.click(grants.getByRole("button", { name: "Remove" }));
    expect(api.forgetGrant).toHaveBeenCalledWith("cargo build");
    expect(screen.getByRole("status")).toHaveTextContent("Forgot cargo build.");
    expect(screen.queryByRole("heading", { name: "Remembered commands" })).toBeNull();
  });

  it("allows every time then turns paired computers off", async () => {
    api.getPermissions.mockResolvedValue(EMPTY);
    api.allowHubSendEveryTime.mockResolvedValue(HUB_ALLOW);
    api.askHubSendEachTime.mockResolvedValue({
      everyTime: false,
      status: "Off. The current share and hand-off were dropped.",
    });
    render(<Permissions />);
    const row = await screen.findByRole("group", { name: "Paired computers send" });
    expect(
      screen.getByText(
        "/sync and /inhabit share chats and memory with paired computers. They send only while this is on Allow every time; Off also drops anything already published.",
      ),
    ).toBeVisible();
    expect(within(row).getByRole("button", { name: "Off" })).toHaveAttribute("aria-pressed", "true");
    expect(within(row).getByRole("button", { name: ALLOW_EVERY_TIME })).toHaveAttribute("aria-pressed", "false");

    await userEvent.click(within(row).getByRole("button", { name: ALLOW_EVERY_TIME }));
    expect(api.allowHubSendEveryTime).toHaveBeenCalled();
    expect(await screen.findByText(HUB_ALLOW.status)).toBeVisible();
    expect(within(row).getByRole("button", { name: ALLOW_EVERY_TIME })).toHaveAttribute("aria-pressed", "true");

    await userEvent.click(within(row).getByRole("button", { name: ASK_EACH_TIME }));
    expect(api.askHubSendEachTime).toHaveBeenCalled();
    expect(
      await screen.findByText("Off. The current share and hand-off were dropped."),
    ).toBeVisible();
    expect(within(row).getByRole("button", { name: ASK_EACH_TIME })).toHaveAttribute("aria-pressed", "true");
  });

  it("hides paired computers when the hub grant is not on this computer", async () => {
    api.getPermissions.mockResolvedValue(EMPTY);
    api.getHubSendGrant.mockRejectedValue(new Error("That works on your computer."));
    render(<Permissions />);
    expect(await screen.findByText("No saved rules.")).toBeVisible();
    expect(api.getHubSendGrant).toHaveBeenCalled();
    expect(screen.queryByText(HUB_GRANT_NOTE)).toBeNull();
    expect(screen.queryByRole("button", { name: ALLOW_EVERY_TIME })).toBeNull();
  });
});
