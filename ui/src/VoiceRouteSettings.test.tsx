import "@testing-library/jest-dom/vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { VoiceRouteConfig } from "./api";

const api = vi.hoisted(() => ({
  getVoiceRoute: vi.fn<() => Promise<VoiceRouteConfig>>(),
  setVoiceRoute: vi.fn<(config: VoiceRouteConfig) => Promise<VoiceRouteConfig>>(),
}));

vi.mock("./api", () => api);

import { VoiceRouteSettings } from "./VoiceRouteSettings";

describe("VoiceRouteSettings", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.getVoiceRoute.mockResolvedValue({ mode: "auto", redactPii: false });
    api.setVoiceRoute.mockImplementation(async (cfg) => cfg);
  });

  it("loads the current mode and switches between Auto and Local only", async () => {
    render(<VoiceRouteSettings />);
    const group = await screen.findByRole("group", { name: "Voice routing mode" });
    expect(within(group).getByRole("button", { name: "Auto" })).toHaveAttribute("aria-pressed", "true");

    await userEvent.click(within(group).getByRole("button", { name: "Local only" }));
    expect(api.setVoiceRoute).toHaveBeenCalledWith({ mode: "local_only", redactPii: false });
    expect(within(group).getByRole("button", { name: "Local only" })).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.getByText("Local only keeps speech to text, replies, and spoken voice on this computer."),
    ).toBeInTheDocument();
  });

  it("shows the saved Hide personal details in dictation switch and saves a flip with the mode kept", async () => {
    api.getVoiceRoute.mockResolvedValue({ mode: "local_only", redactPii: true });
    render(<VoiceRouteSettings />);
    const sw = await screen.findByRole("switch", { name: "Hide personal details in dictation" });
    expect(sw).toHaveAttribute("aria-checked", "true");
    expect(
      screen.getByText(
        "Off until you turn it on. Push to talk and voice mode ask xAI speech to text to replace names, contact details, card numbers and bank numbers with tags such as [NAME_1]. Speech heard on this computer is not masked.",
      ),
    ).toBeVisible();

    await userEvent.click(sw);
    expect(api.setVoiceRoute).toHaveBeenCalledWith({ mode: "local_only", redactPii: false });
    expect(screen.getByRole("switch", { name: "Hide personal details in dictation" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
  });

  it("offers no per-stage source or model picker", async () => {
    render(<VoiceRouteSettings />);
    const group = await screen.findByRole("group", { name: "Voice routing mode" });
    expect(within(group).getAllByRole("button").map((b) => b.textContent)).toEqual(["Auto", "Local only"]);
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(screen.queryByText(/pinned/i)).toBeNull();
    expect(screen.queryByText(/reply model/i)).toBeNull();
  });

  it("shows save failures cleanly and keeps the previous state", async () => {
    api.setVoiceRoute.mockRejectedValueOnce(new Error("Could not save voice-route.json"));
    render(<VoiceRouteSettings />);
    const group = await screen.findByRole("group", { name: "Voice routing mode" });
    await userEvent.click(within(group).getByRole("button", { name: "Local only" }));
    expect(await screen.findByText("Could not save voice-route.json")).toHaveClass("note", "error");
    expect(within(group).getByRole("button", { name: "Auto" })).toHaveAttribute("aria-pressed", "true");
    expect(within(group).getByRole("button", { name: "Local only" })).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("switch", { name: "Hide personal details in dictation" })).toHaveAttribute(
      "aria-checked",
      "false",
    );
  });

  it("disables controls while a save is in flight so concurrent clicks cannot race", async () => {
    let resolveSave!: (cfg: VoiceRouteConfig) => void;
    api.setVoiceRoute.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveSave = resolve;
        }),
    );
    render(<VoiceRouteSettings />);
    const group = await screen.findByRole("group", { name: "Voice routing mode" });
    const localBtn = within(group).getByRole("button", { name: "Local only" });
    const sw = screen.getByRole("switch", { name: "Hide personal details in dictation" });

    await userEvent.click(localBtn);
    expect(localBtn).toBeDisabled();
    expect(sw).toBeDisabled();
    await userEvent.click(sw);
    expect(api.setVoiceRoute).toHaveBeenCalledTimes(1);

    resolveSave({ mode: "local_only", redactPii: false });
    expect(await within(group).findByRole("button", { name: "Local only" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(localBtn).not.toBeDisabled();
    expect(sw).not.toBeDisabled();
  });

  it("shows an error card with Retry when initial load fails and recovers on Retry", async () => {
    api.getVoiceRoute
      .mockRejectedValueOnce(new Error("Voice routing offline"))
      .mockResolvedValueOnce({ mode: "local_only", redactPii: false });
    render(<VoiceRouteSettings />);
    expect(await screen.findByRole("alert", { name: "Voice routing error" })).toHaveTextContent(
      "Voice routing offline",
    );
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    const group = await screen.findByRole("group", { name: "Voice routing mode" });
    expect(within(group).getByRole("button", { name: "Local only" })).toHaveAttribute("aria-pressed", "true");
  });

  it("shows a Loading placeholder while getVoiceRoute is pending", async () => {
    let resolveLoad!: (cfg: VoiceRouteConfig) => void;
    api.getVoiceRoute.mockImplementationOnce(
      () => new Promise((resolve) => (resolveLoad = resolve)),
    );
    render(<VoiceRouteSettings />);
    const status = screen.getByRole("status");
    expect(status).toHaveTextContent("Loading voice routing…");
    expect(status).toHaveAttribute("aria-busy", "true");
    resolveLoad({ mode: "auto", redactPii: false });
    expect(await screen.findByRole("group", { name: "Voice routing mode" })).toBeVisible();
  });
});
