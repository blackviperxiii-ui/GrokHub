import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const external = vi.hoisted(() => ({
  openExternal: vi.fn<(url: string) => Promise<void>>(),
}));

vi.mock("../../external", async (load) => ({
  ...(await load<typeof import("../../external")>()),
  openExternal: external.openExternal,
}));

import { AssistantBubble, sentPictureAlt, UserBubble } from "./MessageBubble";

const SOURCED_REPLY = [
  "PETG prints best at **240 °C** with the bed at `80 °C`.",
  "",
  "Sources:",
  "- https://www.example.com/petg-guide",
  "- https://docs.example.org/materials/petg?lang=en",
].join("\n");

const bubble = (role: "user" | "assistant") =>
  document.querySelector<HTMLElement>(`.bubble[data-role="${role}"]`)!;

describe("AssistantBubble", () => {
  beforeEach(() => {
    external.openExternal.mockReset().mockResolvedValue();
  });

  it("renders the reply's Markdown as elements", () => {
    render(
      <AssistantBubble
        streaming={false}
        text={[
          "## Bed levelling",
          "",
          "Use the **paper test**, then run `G29` and read the [guide](https://example.com/level).",
          "",
          "- Heat the bed",
          "- Wipe the nozzle",
        ].join("\n")}
      />,
    );
    const reply = bubble("assistant");
    expect(within(reply).getByRole("heading", { name: "Bed levelling" })).toBeInTheDocument();
    expect(reply.querySelector("strong")).toHaveTextContent(/^paper test$/);
    expect(reply.querySelector("code")).toHaveTextContent(/^G29$/);
    const link = within(reply).getByRole("link", { name: "guide" });
    expect(link).toHaveAttribute("href", "https://example.com/level");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(within(reply).getAllByRole("listitem").map((item) => item.textContent)).toEqual([
      "Heat the bed",
      "Wipe the nozzle",
    ]);
    // The marks are gone: only the words they wrapped are on screen.
    expect(reply).not.toHaveTextContent("**");
    expect(reply).not.toHaveTextContent("##");
  });

  it("shows raw HTML in a reply as the characters it is", () => {
    render(<AssistantBubble streaming={false} text={'Run <script>alert("hi")</script> <b>now</b>'} />);
    const reply = bubble("assistant");
    expect(reply.querySelector("script")).toBeNull();
    expect(reply.querySelector("b")).toBeNull();
    expect(reply).toHaveTextContent('Run <script>alert("hi")</script> <b>now</b>');
  });

  it("turns a finished reply's trailing Sources list into one chip per site", async () => {
    const user = userEvent.setup();
    render(<AssistantBubble streaming={false} text={SOURCED_REPLY} />);
    const reply = bubble("assistant");
    const chips = within(reply).getByRole("list", { name: "Sources" });
    expect(within(chips).getAllByRole("button").map((chip) => chip.textContent)).toEqual([
      "example.com",
      "docs.example.org",
    ]);
    // The answer keeps its Markdown and loses the raw list.
    expect(reply.querySelector("strong")).toHaveTextContent(/^240 °C$/);
    expect(reply).not.toHaveTextContent("Sources:");
    expect(reply).not.toHaveTextContent("https://");

    const second = within(chips).getByRole("button", { name: "Open docs.example.org" });
    expect(second).toHaveAttribute("title", "https://docs.example.org/materials/petg?lang=en");
    await user.click(second);
    expect(external.openExternal.mock.calls).toEqual([
      ["https://docs.example.org/materials/petg?lang=en"],
    ]);
  });

  it("keeps the Sources list as text while the reply is still streaming", () => {
    render(<AssistantBubble streaming text={SOURCED_REPLY} />);
    const reply = bubble("assistant");
    expect(reply).toHaveClass("streaming");
    expect(within(reply).queryByRole("list", { name: "Sources" })).not.toBeInTheDocument();
    expect(reply).toHaveTextContent("Sources:");
    expect(reply).toHaveTextContent("https://www.example.com/petg-guide");
  });

  it("draws no chips for a reply that ends in ordinary text", () => {
    render(<AssistantBubble streaming={false} text="See https://example.com/a for the full table." />);
    const reply = bubble("assistant");
    expect(within(reply).queryByRole("list", { name: "Sources" })).not.toBeInTheDocument();
    expect(within(reply).queryByRole("button")).not.toBeInTheDocument();
    expect(reply).toHaveTextContent("See https://example.com/a for the full table.");
  });

  it("opens the menu at the pointer on right-click and blocks the browser's own menu", () => {
    const onMenu = vi.fn();
    render(<AssistantBubble streaming={false} text="Done." onMenu={onMenu} />);
    const allowed = fireEvent.contextMenu(bubble("assistant"), { clientX: 320, clientY: 144 });
    expect(allowed).toBe(false);
    expect(onMenu.mock.calls).toEqual([[320, 144]]);
  });

  it("opens the menu under the ··· button", async () => {
    const user = userEvent.setup();
    const onMenu = vi.fn();
    render(<AssistantBubble streaming={false} text="Done." onMenu={onMenu} />);
    const more = screen.getByRole("button", { name: "Message options" });
    more.getBoundingClientRect = () => new DOMRect(600, 200, 24, 24);
    await user.click(more);
    expect(onMenu.mock.calls).toEqual([[600, 224]]);
    // The mark is hidden from the bubble's text, so a copy is the message alone.
    expect(bubble("assistant")).toHaveTextContent(/^Done\.$/);
  });

  it("leaves right-click alone and draws no ··· when the bubble has no menu", () => {
    render(<AssistantBubble streaming={false} text="Done." />);
    expect(fireEvent.contextMenu(bubble("assistant"), { clientX: 10, clientY: 10 })).toBe(true);
    expect(screen.queryByRole("button", { name: "Message options" })).not.toBeInTheDocument();
  });

  it("names the files it couldn't confirm, one or many", () => {
    const { rerender } = render(
      <AssistantBubble streaming={false} text="Saved." unverified={["notes/plan.md"]} />,
    );
    expect(screen.getByRole("status", { name: "Unconfirmed file" })).toHaveTextContent(
      /couldn't confirm this file exists: notes\/plan\.md$/,
    );
    rerender(
      <AssistantBubble streaming={false} text="Saved." unverified={["notes/plan.md", "out/part.stl"]} />,
    );
    expect(screen.getByRole("status", { name: "Unconfirmed files" })).toHaveTextContent(
      /couldn't confirm these files exist: notes\/plan\.md, out\/part\.stl$/,
    );
    rerender(<AssistantBubble streaming={false} text="Saved." unverified={[]} />);
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
  });
});

describe("UserBubble", () => {
  it("shows what was typed as plain text, Markdown marks and all", () => {
    render(<UserBubble text="use **two** `walls` and <b>brim</b>" msgId="m1" />);
    const sent = bubble("user");
    expect(sent).toHaveTextContent(/^use \*\*two\*\* `walls` and <b>brim<\/b>$/);
    expect(sent.querySelector("strong, code, b")).toBeNull();
    expect(sent.closest(".msg-block")).toHaveAttribute("data-msg-id", "m1");
  });

  it("names each sent picture by its label, or by its place when it has none", () => {
    render(
      <UserBubble
        text="what failed here?"
        pictures={[
          { src: "data:image/png;base64,AAAA", label: "  first-layer.png  " },
          { src: "data:image/png;base64,BBBB" },
          { src: "data:image/png;base64,CCCC", label: "   " },
        ]}
      />,
    );
    const pictures = screen.getAllByRole("img");
    expect(pictures.map((picture) => picture.getAttribute("alt"))).toEqual([
      "first-layer.png",
      "Picture 2 you sent",
      "Picture 3 you sent",
    ]);
    expect(pictures.map((picture) => picture.getAttribute("src"))).toEqual([
      "data:image/png;base64,AAAA",
      "data:image/png;base64,BBBB",
      "data:image/png;base64,CCCC",
    ]);
    // Alt text is for the picture; the bubble's own text is still the message.
    expect(bubble("user")).toHaveTextContent(/^what failed here\?$/);
  });

  it("draws no picture strip for a message sent without any", () => {
    const { rerender } = render(<UserBubble text="hello" />);
    expect(document.querySelector(".sent-pictures")).toBeNull();
    rerender(<UserBubble text="hello" pictures={[]} />);
    expect(document.querySelector(".sent-pictures")).toBeNull();
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
  });

  it("opens the menu at the pointer on right-click and under the ··· button", async () => {
    const user = userEvent.setup();
    const onMenu = vi.fn();
    render(<UserBubble text="hello" onMenu={onMenu} />);
    expect(fireEvent.contextMenu(bubble("user"), { clientX: 48, clientY: 512 })).toBe(false);
    const more = screen.getByRole("button", { name: "Message options" });
    more.getBoundingClientRect = () => new DOMRect(900, 40, 24, 24);
    await user.click(more);
    expect(onMenu.mock.calls).toEqual([
      [48, 512],
      [900, 64],
    ]);
  });

  it("leaves right-click alone when the bubble has no menu", () => {
    render(<UserBubble text="hello" />);
    expect(fireEvent.contextMenu(bubble("user"), { clientX: 10, clientY: 10 })).toBe(true);
    expect(screen.queryByRole("button", { name: "Message options" })).not.toBeInTheDocument();
  });

  it("marks a steered message and jumps to the message it quotes", async () => {
    const user = userEvent.setup();
    const onJumpReply = vi.fn();
    render(
      <UserBubble
        text="try 0.2 mm layers"
        steered
        replyTo={{ id: "m7", role: "assistant", text: "Which layer height?" }}
        onJumpReply={onJumpReply}
      />,
    );
    expect(bubble("user")).toHaveTextContent(/^Steeredtry 0\.2 mm layers$/);
    const quote = screen.getByRole("button", { name: "Jump to quoted message: Which layer height?" });
    expect(quote).toHaveTextContent(/^AssistantWhich layer height\?$/);
    await user.click(quote);
    expect(onJumpReply.mock.calls).toEqual([["m7"]]);
  });
});

describe("sentPictureAlt", () => {
  it("uses the trimmed label, and counts from one without it", () => {
    expect(sentPictureAlt({ src: "a.png", label: " bench.jpg " }, 0)).toBe("bench.jpg");
    expect(sentPictureAlt({ src: "a.png" }, 0)).toBe("Picture 1 you sent");
    expect(sentPictureAlt({ src: "a.png", label: "" }, 4)).toBe("Picture 5 you sent");
    expect(sentPictureAlt({ src: "a.png", label: "\t\n" }, 9)).toBe("Picture 10 you sent");
  });
});
