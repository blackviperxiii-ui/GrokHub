import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PageBoundary } from "./PageBoundary";

let broken = true;

function Widget({ name }: { name: string }) {
  if (broken && name === "chat") throw new Error("chat blew up");
  return <p>{name} pane</p>;
}

function Shell({ shown = true }: { shown?: boolean }) {
  return (
    <div>
      <nav aria-label="Views">
        <button type="button">Chat</button>
      </nav>
      <PageBoundary shown={shown}>
        <Widget name="chat" />
      </PageBoundary>
      <PageBoundary>
        <Widget name="automations" />
      </PageBoundary>
    </div>
  );
}

describe("PageBoundary", () => {
  afterEach(() => {
    broken = true;
  });

  it("confines a render error to its pane and leaves the shell and siblings", () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    render(<Shell />);
    expect(screen.getByRole("alert")).toHaveTextContent("This page hit a snag: chat blew up");
    expect(screen.getByRole("navigation", { name: "Views" })).toBeInTheDocument();
    expect(screen.getByText("automations pane")).toBeInTheDocument();
    quiet.mockRestore();
  });

  it("Try again renders the pane once it works", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    render(<Shell />);
    broken = false;
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByText("chat pane")).toBeInTheDocument();
    quiet.mockRestore();
  });

  it("says nothing for a failed pane that is hidden", () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    render(<Shell shown={false} />);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByText("automations pane")).toBeInTheDocument();
    quiet.mockRestore();
  });
});
