import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PAGE_ERROR_MESSAGE } from "./ErrorCard";
import { PageBoundary } from "./PageBoundary";

const api = vi.hoisted(() => ({
  reportError: vi.fn().mockResolvedValue({ id: "er-1" }),
}));

const reload = vi.hoisted(() => ({ reloadUi: vi.fn() }));

vi.mock("../../api", () => api);
vi.mock("./reloadUi", () => reload);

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
    api.reportError.mockClear();
    reload.reloadUi.mockClear();
  });

  it("confines a render error to its pane and leaves the shell and siblings", () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    render(<Shell />);
    expect(screen.getByRole("alert")).toHaveTextContent(PAGE_ERROR_MESSAGE);
    expect(screen.getByRole("button", { name: "Reload" })).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Views" })).toBeInTheDocument();
    expect(screen.getByText("automations pane")).toBeInTheDocument();
    quiet.mockRestore();
  });

  it("reports the crash locally and Reload remounts the page", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    render(<Shell />);
    expect(api.reportError).toHaveBeenCalledWith(
      "ui",
      "chat blew up",
      expect.stringContaining("chat blew up"),
    );
    await userEvent.click(screen.getByRole("button", { name: "Reload" }));
    expect(reload.reloadUi).toHaveBeenCalledTimes(1);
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
