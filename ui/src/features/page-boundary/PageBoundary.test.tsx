import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import type { ComponentType } from "react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PAGE_ERROR_MESSAGE } from "./ErrorCard";
import { PageBoundary } from "./PageBoundary";
import { retryableLazy } from "./retryableLazy";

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
    expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reload everything" })).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "Views" })).toBeInTheDocument();
    expect(screen.getByText("automations pane")).toBeInTheDocument();
    quiet.mockRestore();
  });

  it("reports the crash locally and Reload everything remounts the UI", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    render(<Shell />);
    expect(api.reportError).toHaveBeenCalledWith(
      "ui",
      "chat blew up",
      expect.stringContaining("chat blew up"),
    );
    await userEvent.click(screen.getByRole("button", { name: "Reload everything" }));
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

  it("Try again re-renders only the broken page and keeps typed text on another page", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    render(
      <div>
        <PageBoundary>
          <Widget name="chat" />
        </PageBoundary>
        <PageBoundary>
          <input aria-label="Message" />
        </PageBoundary>
      </div>,
    );
    await userEvent.type(screen.getByRole("textbox", { name: "Message" }), "half a thought");
    broken = false;
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(screen.getByText("chat pane")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("half a thought");
    expect(reload.reloadUi).not.toHaveBeenCalled();
    expect(api.reportError).toHaveBeenCalledTimes(1);
    quiet.mockRestore();
  });

  it("Try again shows the error again when the page still throws", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    render(
      <PageBoundary>
        <Widget name="chat" />
      </PageBoundary>,
    );
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(screen.getByRole("alert")).toHaveTextContent(PAGE_ERROR_MESSAGE);
    expect(api.reportError).toHaveBeenCalledTimes(2);
    quiet.mockRestore();
  });

  it("loads a view whose chunk failed once when Try again is pressed", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    const Loaded: ComponentType<{ name: string }> = ({ name }) => <p>{name} view</p>;
    const load = vi
      .fn<() => Promise<{ default: ComponentType<{ name: string }> }>>()
      .mockRejectedValueOnce(new Error("Failed to fetch dynamically imported module"))
      .mockResolvedValue({ default: Loaded });
    const View = retryableLazy(load);
    render(
      <PageBoundary>
        <View name="memory" />
      </PageBoundary>,
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(PAGE_ERROR_MESSAGE);
    expect(load).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("memory view")).toBeInTheDocument();
    expect(load).toHaveBeenCalledTimes(2);
    expect(reload.reloadUi).not.toHaveBeenCalled();
    quiet.mockRestore();
  });

  it("a view that failed under one retried page still loads when a fresh page retries", async () => {
    const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
    const Loaded: ComponentType = () => <p>shared view</p>;
    const load = vi
      .fn<() => Promise<{ default: ComponentType }>>()
      .mockRejectedValue(new Error("Failed to fetch dynamically imported module"));
    const View = retryableLazy(load);
    const first = render(
      <PageBoundary>
        <View />
      </PageBoundary>,
    );
    await screen.findByRole("alert");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    await userEvent.click(await screen.findByRole("button", { name: "Try again" }));
    await screen.findByRole("alert");
    expect(load).toHaveBeenCalledTimes(3);
    first.unmount();

    load.mockResolvedValue({ default: Loaded });
    render(
      <PageBoundary>
        <View />
      </PageBoundary>,
    );
    await userEvent.click(await screen.findByRole("button", { name: "Try again" }));
    expect(await screen.findByText("shared view")).toBeInTheDocument();
    expect(load).toHaveBeenCalledTimes(4);
    quiet.mockRestore();
  });
});
