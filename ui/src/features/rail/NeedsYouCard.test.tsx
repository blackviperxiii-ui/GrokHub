import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { Item } from "../../Chat";
import { RailProvider } from "./RailContext";
import { NeedsYouCard, collectNeedsYou } from "./NeedsYouCard";

const ITEMS: Item[] = [
  { kind: "user", text: "Run check" },
  {
    kind: "permission",
    id: "perm-1",
    title: "Run PowerShell",
    action: "Get-Service",
    reason: "Inspect driver service",
    answer: null,
  },
  {
    kind: "permission",
    id: "perm-answered",
    title: "Read file",
    action: "cat notes.txt",
    reason: "",
    answer: "allow",
  },
  {
    kind: "elicit",
    id: "el-1",
    server: "Plan",
    message: "Approve deployment plan?",
    mode: "form",
    url: "",
    fieldName: null,
    fieldTitle: "Deployment plan",
    secret: false,
    answer: null,
  },
];

describe("NeedsYouCard", () => {
  it("extracts only unanswered permission, elicit, and confirmation items", () => {
    const notices = collectNeedsYou(ITEMS);
    expect(notices.map((n) => [n.id, n.index, n.kind, n.title])).toEqual([
      ["perm-1", 1, "permission", "Approve: Run PowerShell"],
      ["el-1", 3, "elicit", "Review plan"],
    ]);
  });

  it("stays visible above filler cards under tight height and jumps to the pending row", () => {
    const notices = collectNeedsYou(ITEMS);
    const onJump = vi.fn();
    render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 150 }}>
        <NeedsYouCard notices={notices} onJump={onJump} />
      </RailProvider>,
    );

    const card = screen.getByRole("region", { name: "Needs you" });
    expect(card).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: /Run PowerShell/ }));
    expect(onJump).toHaveBeenCalledWith(1);
  });

  it("does not mount when nothing needs attention", () => {
    render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 600 }}>
        <NeedsYouCard notices={[]} />
      </RailProvider>,
    );
    expect(screen.queryByRole("region", { name: "Needs you" })).toBeNull();
  });
});
