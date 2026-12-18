import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { DesktopNyxState } from "./desktopNyxApi";

const api = vi.hoisted(() => ({
  desktopNyxGet: vi.fn<() => Promise<DesktopNyxState>>(),
  desktopNyxUndock: vi.fn<() => Promise<DesktopNyxState>>(),
  desktopNyxDock: vi.fn<() => Promise<DesktopNyxState>>(),
  desktopNyxSetOutfit: vi.fn<(id: string | null) => Promise<DesktopNyxState>>(),
  onDesktopNyx: vi.fn<(fn: (s: DesktopNyxState) => void) => Promise<() => void>>(),
}));

let heard: ((s: DesktopNyxState) => void) | null = null;

vi.mock("./desktopNyxApi", () => api);
vi.mock("./transport", () => ({ inShell: () => true }));

import { NyxDock } from "./NyxDock";

function state(over: Partial<DesktopNyxState> = {}): DesktopNyxState {
  return {
    enabled: true,
    undocked: false,
    behind: false,
    adult: false,
    adultsOk: false,
    outfit: null,
    outfitFile: "brand/nyx-hanging-out.jpg",
    outfits: [
      { id: "hanging-out", label: "Hanging out", file: "brand/nyx-hanging-out.jpg", adult: false },
      { id: "working", label: "Working", file: "brand/nyx-working.jpg", adult: false },
    ],
    pos: null,
    effects: { transparent: true, onTop: true },
    companion: "Nyx",
    hiddenForGame: false,
    still: false,
    look: "idle",
    ...over,
  };
}

describe("NyxDock desktop controls", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    heard = null;
    api.onDesktopNyx.mockImplementation((fn) => {
      heard = fn;
      return Promise.resolve(() => {});
    });
    Object.defineProperty(window, "matchMedia", {
      writable: true,
      value: (query: string) => ({
        matches: query.includes("900"),
        media: query,
        addEventListener: () => {},
        removeEventListener: () => {},
        addListener: () => {},
        removeListener: () => {},
        dispatchEvent: () => false,
        onchange: null,
      }),
    });
  });

  it("puts her on the desktop and brings her back", async () => {
    api.desktopNyxGet.mockResolvedValue(state());
    api.desktopNyxUndock.mockResolvedValue(state({ undocked: true }));
    api.desktopNyxDock.mockResolvedValue(state({ undocked: false }));
    render(<NyxDock url="/nyx.jpg" mood="hanging-out" />);
    const put = await screen.findByRole("button", { name: "Put her on the desktop" });
    await userEvent.click(put);
    await waitFor(() => expect(api.desktopNyxUndock).toHaveBeenCalled());
    expect(await screen.findByRole("button", { name: "Bring her back" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Bring her back" }));
    await waitFor(() => expect(api.desktopNyxDock).toHaveBeenCalled());
  });

  it("follows the tray: she goes out without the dock's button", async () => {
    api.desktopNyxGet.mockResolvedValue(state());
    render(<NyxDock url="/nyx.jpg" mood="hanging-out" />);
    await screen.findByRole("button", { name: "Put her on the desktop" });
    act(() => heard?.(state({ undocked: true })));
    expect(screen.getByRole("button", { name: "Bring her back" })).toBeVisible();
    expect(api.desktopNyxUndock).toHaveBeenCalledTimes(0);
  });

  it("saves a wardrobe pick from the dock", async () => {
    api.desktopNyxGet.mockResolvedValue(state());
    api.desktopNyxSetOutfit.mockResolvedValue(state({ outfit: "working" }));
    render(<NyxDock url="/nyx.jpg" mood="hanging-out" />);
    const select = await screen.findByLabelText("Outfit");
    await userEvent.selectOptions(select, "working");
    await waitFor(() => expect(api.desktopNyxSetOutfit).toHaveBeenCalledWith("working"));
  });

  it("shows a plain error when she can't go out, keeps her docked, and clears it on the next success", async () => {
    api.desktopNyxGet.mockResolvedValue(state());
    api.desktopNyxUndock
      .mockRejectedValueOnce(new Error("The desktop window could not open."))
      .mockResolvedValueOnce(state({ undocked: true }));
    render(<NyxDock url="/nyx.jpg" mood="hanging-out" />);
    await userEvent.click(await screen.findByRole("button", { name: "Put her on the desktop" }));
    expect(await screen.findByRole("status")).toHaveTextContent("The desktop window could not open.");
    const put = screen.getByRole("button", { name: "Put her on the desktop" });
    expect(put).toBeEnabled();
    await userEvent.click(put);
    expect(await screen.findByRole("button", { name: "Bring her back" })).toBeVisible();
    expect(screen.queryByRole("status")).toBeNull();
    expect(api.desktopNyxUndock).toHaveBeenCalledTimes(2);
  });

  it("sends one request for rapid clicks and locks the controls until it answers", async () => {
    api.desktopNyxGet.mockResolvedValue(state());
    let answer: (s: DesktopNyxState) => void = () => {};
    api.desktopNyxUndock.mockReturnValue(
      new Promise<DesktopNyxState>((resolve) => {
        answer = resolve;
      }),
    );
    render(<NyxDock url="/nyx.jpg" mood="hanging-out" />);
    const put = await screen.findByRole("button", { name: "Put her on the desktop" });
    await userEvent.click(put);
    await userEvent.click(put);
    expect(api.desktopNyxUndock).toHaveBeenCalledTimes(1);
    expect(put).toBeDisabled();
    expect(screen.getByLabelText("Outfit")).toBeDisabled();
    await act(async () => answer(state({ undocked: true })));
    const back = screen.getByRole("button", { name: "Bring her back" });
    expect(back).toBeEnabled();
    expect(screen.getByLabelText("Outfit")).toBeEnabled();
  });

  it("keeps the saved outfit showing when a wardrobe pick fails", async () => {
    api.desktopNyxGet.mockResolvedValue(state({ outfit: "hanging-out" }));
    api.desktopNyxSetOutfit.mockRejectedValue("Outfit file is missing");
    render(<NyxDock url="/nyx.jpg" mood="hanging-out" />);
    const select = await screen.findByLabelText<HTMLSelectElement>("Outfit");
    await userEvent.selectOptions(select, "working");
    expect(await screen.findByRole("status")).toHaveTextContent("Outfit file is missing");
    expect(api.desktopNyxSetOutfit).toHaveBeenCalledWith("working");
    expect(select.value).toBe("hanging-out");
    expect(select).toBeEnabled();
  });

  it("hides desktop controls while the Labs switch is off", async () => {
    api.desktopNyxGet.mockResolvedValue(state({ enabled: false }));
    render(<NyxDock url="/nyx.jpg" mood="hanging-out" />);
    expect(await screen.findByText("Hanging out")).toBeVisible();
    expect(screen.queryByRole("button", { name: "Put her on the desktop" })).toBeNull();
  });
});
