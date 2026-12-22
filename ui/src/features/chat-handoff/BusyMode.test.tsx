import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { asBusyMode, BusyModeToggle, QueuedTasks } from "./BusyMode";

describe("busy mode", () => {
  it("treats only queue as queue", () => {
    expect(asBusyMode("queue")).toBe("queue");
    expect(asBusyMode("steer")).toBe("steer");
    expect(asBusyMode("later")).toBe("steer");
  });

  it("marks the chosen mode and lists queued tasks in order", async () => {
    const onMode = vi.fn();
    render(
      <>
        <BusyModeToggle mode="steer" onMode={onMode} />
        <QueuedTasks lines={["then deploy", "and tell me"]} />
      </>,
    );
    expect(screen.getByRole("button", { name: "Steer" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Queue" })).toHaveAttribute("aria-pressed", "false");
    await userEvent.click(screen.getByRole("button", { name: "Queue" }));
    expect(onMode).toHaveBeenCalledWith("queue");
    const list = screen.getByRole("list", { name: "Queued tasks" });
    expect(list).toHaveTextContent("then deploy");
    expect(list.textContent).toBe("then deployand tell me");
  });
});
