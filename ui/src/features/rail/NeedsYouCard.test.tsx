import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { Item } from "../../Chat";
import { RailProvider } from "./RailContext";
import { NeedsYouCard, collectNeedsYou } from "./NeedsYouCard";

const ITEMS: Item[] = [
  { kind: "user", text: "Run check" },
  { kind: "assistant", text: "Checking the driver service.", streaming: false },
  {
    kind: "elicit",
    id: "el-answered",
    server: "Question",
    message: "Which service?",
    mode: "form",
    url: "",
    fieldName: "answer",
    fieldTitle: "Your answer",
    secret: false,
    answer: "accept",
  },
  {
    kind: "elicit",
    id: "el-1",
    server: "Question",
    message: "Run PowerShell on which deployment?",
    mode: "form",
    url: "",
    fieldName: null,
    fieldTitle: "Deployment plan",
    secret: false,
    answer: null,
  },
];

describe("NeedsYouCard", () => {
  it("extracts only unanswered questions and confirmations, never an approval", () => {
    const notices = collectNeedsYou(ITEMS);
    expect(notices.map((n) => [n.id, n.index, n.kind, n.title])).toEqual([
      ["el-1", 3, "elicit", "Question: Deployment plan"],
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
    fireEvent.click(screen.getByRole("button", { name: /Deployment plan/ }));
    expect(onJump).toHaveBeenCalledWith(3);
  });

  it("does not mount when nothing needs attention", () => {
    render(
      <RailProvider className="chat-side" bounds={{ width: 320, height: 600 }}>
        <NeedsYouCard notices={[]} />
      </RailProvider>,
    );
    expect(screen.queryByRole("region", { name: "Needs you" })).toBeNull();
  });

  it("renders inline on phone/remote and invokes quick approve and deny answers", () => {
    const notices = collectNeedsYou(ITEMS);
    const onJump = vi.fn();
    const onAnswer = vi.fn();
    render(<NeedsYouCard inline notices={notices} onJump={onJump} onAnswer={onAnswer} />);

    expect(screen.getByRole("region", { name: "Needs you" })).toHaveClass("needs-you-inline");
    const approve = screen.getByRole("button", { name: "Approve" });
    const deny = screen.getByRole("button", { name: "Deny" });
    expect(approve).toHaveClass("cta");
    expect(deny).toHaveClass("quiet");
    expect(deny).not.toHaveClass("danger");
    fireEvent.click(approve);
    expect(onAnswer).toHaveBeenCalledWith(notices[0], true);
    fireEvent.click(deny);
    expect(onAnswer).toHaveBeenCalledWith(notices[0], false);
  });
});
