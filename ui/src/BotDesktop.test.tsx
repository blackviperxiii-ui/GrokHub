import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { BotDesktop as Shape } from "./botDesktopApi";

const api = vi.hoisted(() => ({
  getBotDesktop: vi.fn<() => Promise<Shape | null>>(),
  setBotDesktop: vi.fn<(on: boolean) => Promise<Shape | null>>(),
  botDesktopFrame: vi.fn<() => Promise<string | null>>(),
  PREVIEW_EVERY_MS: 1500,
}));
vi.mock("./botDesktopApi", () => api);

import { BotDesktop } from "./BotDesktop";

const off: Shape = { supported: true, on: false, display: null, problem: null };

describe("Bot Desktop setting", () => {
  beforeEach(() => {
    api.getBotDesktop.mockReset();
    api.setBotDesktop.mockReset();
    api.botDesktopFrame.mockReset();
    api.botDesktopFrame.mockResolvedValue(null);
  });

  it("shows a load error and retries the read", async () => {
    api.getBotDesktop.mockRejectedValueOnce(new Error("Unavailable"));
    api.getBotDesktop.mockResolvedValueOnce(off);
    render(<BotDesktop />);
    expect((await screen.findByRole("alert")).textContent).toBe("Couldn't read Bot Desktop settings.");
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("switch")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(api.getBotDesktop).toHaveBeenCalledTimes(2);
  });

  it("formats a rejected toggle's error without the Error prefix", async () => {
    api.getBotDesktop.mockResolvedValue(off);
    api.setBotDesktop.mockRejectedValue(new Error("Could not start the screen."));
    render(<BotDesktop />);
    const toggle = await screen.findByRole("switch");
    await userEvent.click(toggle);
    expect(await screen.findByText("Could not start the screen.")).toBeTruthy();
    expect(toggle.getAttribute("aria-checked")).toBe("false");
  });

  it("stays hidden where it can't run", async () => {
    api.getBotDesktop.mockResolvedValue({ ...off, supported: false });
    const { container } = render(<BotDesktop />);
    await waitFor(() => expect(api.getBotDesktop).toHaveBeenCalledTimes(1));
    expect(container.textContent).toBe("");
  });

  it("turns on and shows the screen it runs on", async () => {
    api.getBotDesktop.mockResolvedValue(off);
    api.setBotDesktop.mockResolvedValue({ ...off, on: true, display: ":90" });
    render(<BotDesktop />);
    const toggle = await screen.findByRole("switch", { name: /work on its own screen/i });
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    await userEvent.click(toggle);
    expect(api.setBotDesktop).toHaveBeenCalledWith(true);
    const status = await screen.findByText("Nyx Agent's desktop is running.");
    expect(status).toBeTruthy();
    expect(status.getAttribute("title")).toBe("Display :90");
    expect(screen.queryByText(/Running on display/i)).toBeNull();
    expect(toggle.getAttribute("aria-checked")).toBe("true");
  });

  it("previews the screen while it runs", async () => {
    api.getBotDesktop.mockResolvedValue({ ...off, on: true, display: ":91" });
    api.botDesktopFrame.mockResolvedValue("data:image/jpeg;base64,AAAA");
    render(<BotDesktop />);
    const shot = await screen.findByAltText("What the Bot Desktop shows now");
    expect(shot.getAttribute("src")).toBe("data:image/jpeg;base64,AAAA");
  });

  it("asks for no frames while it is off", async () => {
    api.getBotDesktop.mockResolvedValue(off);
    render(<BotDesktop />);
    await screen.findByRole("switch", { name: /work on its own screen/i });
    expect(api.botDesktopFrame).not.toHaveBeenCalled();
    expect(screen.queryByAltText("What the Bot Desktop shows now")).toBeNull();
  });

  it("says why a screen couldn't start and leaves the switch off", async () => {
    api.getBotDesktop.mockResolvedValue(off);
    api.setBotDesktop.mockResolvedValue({ ...off, problem: "Xvfb stopped at start (exit status: 1)" });
    render(<BotDesktop />);
    await userEvent.click(await screen.findByRole("switch", { name: /work on its own screen/i }));
    expect(await screen.findByText("Xvfb stopped at start (exit status: 1)")).toBeTruthy();
    expect(screen.getByRole("switch").getAttribute("aria-checked")).toBe("false");
  });
});
