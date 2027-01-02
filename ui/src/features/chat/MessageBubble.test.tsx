import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { MESSAGE_MENU_LABEL } from "../../DeleteMessage";
import { AssistantBubble, UserBubble, sentPictureAlt } from "./MessageBubble";

const PNG = "data:image/png;base64,iVBORw==";

describe("MessageBubble", () => {
  it("renders assistant markdown as formatted text", () => {
    render(<AssistantBubble text="Ship **today** and keep `main` green." streaming={false} />);
    expect(screen.getByText("today").tagName).toBe("STRONG");
    expect(screen.getByText("main").tagName).toBe("CODE");
    expect(screen.queryByText("**today**")).toBeNull();
  });

  it("turns a trailing Sources list into site chips", () => {
    render(
      <AssistantBubble
        text={"Rust 1.92 is out.\n\nSources:\n1. https://blog.rust-lang.org/2026/10/30/Rust-1.92.html\n2. https://www.phoronix.com/news/Rust-1.92\n"}
        streaming={false}
      />,
    );
    expect(screen.getByText("Rust 1.92 is out.")).toBeInTheDocument();
    const chips = screen.getByRole("list", { name: "Sources" });
    expect(chips).toHaveTextContent("blog.rust-lang.org");
    expect(chips).toHaveTextContent("phoronix.com");
    expect(screen.queryByText(/Sources:/)).toBeNull();
  });

  it("opens the bubble menu from a right-click and from the more button", () => {
    const onMenu = vi.fn();
    render(<UserBubble text="Look at this" onMenu={onMenu} />);
    fireEvent.contextMenu(screen.getByText("Look at this"), { clientX: 40, clientY: 80 });
    expect(onMenu).toHaveBeenCalledWith(40, 80);

    fireEvent.click(screen.getByRole("button", { name: MESSAGE_MENU_LABEL }));
    expect(onMenu).toHaveBeenCalledTimes(2);
  });

  it("gives sent pictures alt text from the label or a fallback", () => {
    render(
      <UserBubble
        text="here"
        pictures={[
          { src: PNG, label: "Desk photo" },
          { src: PNG },
        ]}
      />,
    );
    expect(screen.getByRole("img", { name: "Desk photo" })).toHaveAttribute("src", PNG);
    expect(screen.getByRole("img", { name: "Picture 2 you sent" })).toBeInTheDocument();
    expect(sentPictureAlt({ src: PNG, label: "  " }, 0)).toBe("Picture 1 you sent");
  });

  it("never renders a Steered badge and keeps literal 'Steered' user text unchanged", () => {
    const { container } = render(
      <UserBubble text="Steered right into the repo setup" msgId="u1" />,
    );
    expect(container.querySelector(".steer-badge")).toBeNull();
    expect(container.querySelector('[data-role="user"]')?.textContent).toBe(
      "Steered right into the repo setup",
    );
    const { container: plain } = render(
      <UserBubble text="theres no test repo just create one on the desktop" msgId="u2" />,
    );
    expect(plain.querySelector(".steer-badge")).toBeNull();
    expect(plain.querySelector('[data-role="user"]')?.textContent).toBe(
      "theres no test repo just create one on the desktop",
    );
  });

  it("renders a steered user bubble plain without any Steered badge", () => {
    render(<UserBubble text="Focus on tests" steered />);
    expect(screen.getByText("Focus on tests")).toBeVisible();
    expect(screen.queryByText("Steered")).toBeNull();
    expect(document.querySelector(".steer-badge")).toBeNull();
  });

  it("renders code and links inside bold", () => {
    const { container } = render(
      <AssistantBubble text="Run **`npm install`** and read **[the docs](https://example.com)**." streaming={false} />,
    );
    expect(container.querySelector("strong code")?.textContent).toBe("npm install");
    expect(container.querySelector("strong a")?.getAttribute("href")).toBe("https://example.com");
    expect(container.querySelector('[data-role="assistant"]')?.textContent).toBe(
      "Run npm install and read the docs.",
    );
  });

  it("copies a long reply in full and expands it on request", async () => {
    const long = `${"word ".repeat(14_000)}\n\nThe very end.`;
    const onCopy = vi.fn();
    const { container } = render(
      <AssistantBubble
        text={long}
        streaming={false}
        msgId="a1"
        onReply={() => {}}
        onToggleReaction={() => {}}
        onCopy={onCopy}
      />,
    );
    const bubble = container.querySelector('[data-role="assistant"]')!;
    expect(bubble.textContent).not.toContain("The very end.");
    fireEvent.click(await screen.findByRole("button", { name: "Copy reply" }));
    expect(onCopy).toHaveBeenCalledWith("a1", long);
    fireEvent.click(screen.getByRole("button", { name: "Show full reply" }));
    expect(bubble.textContent).toContain("The very end.");
    fireEvent.click(screen.getByRole("button", { name: "Show less" }));
    expect(bubble.textContent).not.toContain("The very end.");
  });

  it("offers no expansion for a short reply", () => {
    render(<AssistantBubble text="Short." streaming={false} />);
    expect(screen.queryByRole("button", { name: "Show full reply" })).toBeNull();
  });

  it("jumps to a quoted message by mouse and by keyboard", async () => {
    const user = userEvent.setup();
    const onJumpReply = vi.fn();
    const quoted = "Raise the first two points of the fan curve and keep the idle floor where it is.";
    render(
      <UserBubble text="Thanks" replyTo={{ id: "a1", role: "assistant", text: quoted }} onJumpReply={onJumpReply} />,
    );
    const quote = screen.getByRole("button", { name: `Jump to quoted message: ${quoted}` });
    await user.click(quote);
    quote.blur();
    await user.tab();
    expect(quote).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(onJumpReply.mock.calls).toEqual([["a1"], ["a1"]]);
  });

  it("opens the bubble menu and the emoji picker from the keyboard", async () => {
    const user = userEvent.setup();
    const onMenu = vi.fn();
    const onToggleReaction = vi.fn();
    render(
      <UserBubble
        text="Look at this"
        msgId="u1"
        onMenu={onMenu}
        onReply={() => {}}
        onToggleReaction={onToggleReaction}
      />,
    );
    const more = await screen.findByRole("button", { name: "More emojis" });
    await user.tab();
    expect(screen.getByRole("button", { name: MESSAGE_MENU_LABEL })).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(onMenu).toHaveBeenCalledTimes(1);

    more.focus();
    await user.keyboard("{Enter}");
    expect(screen.getByRole("dialog", { name: "Searchable emoji picker" })).toBeVisible();
    await user.keyboard("rocket");
    await user.tab();
    await user.keyboard("{Enter}");
    expect(onToggleReaction.mock.calls).toEqual([["u1", "🚀"]]);
    expect(screen.queryByRole("dialog", { name: "Searchable emoji picker" })).toBeNull();
  });
});
