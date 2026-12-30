import "@testing-library/jest-dom/vitest";
import { fireEvent, render, screen } from "@testing-library/react";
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
});
