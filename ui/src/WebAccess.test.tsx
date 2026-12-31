import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { WebAccess as Shape } from "./api";

const api = vi.hoisted(() => ({
  getWebAccess: vi.fn<() => Promise<Shape>>(),
  setWebAccess: vi.fn<(on: boolean) => Promise<Shape>>(),
  setLanListeners: vi.fn<(allow: boolean) => Promise<boolean>>(),
}));

const clipboard = vi.hoisted(() => ({
  copyText: vi.fn<(text: string) => Promise<boolean>>(),
}));

vi.mock("./api", () => api);
vi.mock("./features/clipboard/copyText", () => clipboard);

import {
  CERT_NOTE,
  CODE_COPIED,
  COPY_CODE,
  COPY_FAILED,
  COPY_LINK,
  LAN_LABEL,
  LINK_COPIED,
  RESTARTING,
  REFRESH_MS,
  TURNING_ON,
  WEB_NOTE,
  WebAccess,
} from "./WebAccess";

const PRINT =
  "3A:1F:00:9C:42:7E:D1:08:BB:65:2C:F4:90:1D:E7:53:6A:0B:C8:24:71:9E:F3:5D:86:2A:E0:47:1C:B9:D5:6F";
const OFF: Shape = { on: false, code: "", links: [], fingerprint: "" };
const ON: Shape = {
  on: true,
  code: "0123456789abcdef0123456789abcdef0123456789abcdef",
  links: [
    "https://192.168.1.20:4620/#code=0123456789abcdef0123456789abcdef0123456789abcdef",
    "http://127.0.0.1:41873/#code=0123456789abcdef0123456789abcdef0123456789abcdef",
  ],
  fingerprint: PRINT,
};

describe("WebAccess", () => {
  beforeEach(() => {
    api.getWebAccess.mockReset();
    api.setWebAccess.mockReset();
    api.setLanListeners.mockReset();
    clipboard.copyText.mockReset();
    clipboard.copyText.mockResolvedValue(true);
  });

  it("turns web access on, shows the pairing links and code, and turns it off", async () => {
    api.getWebAccess.mockResolvedValue(OFF);
    api.setWebAccess.mockImplementation(async (on) => (on ? ON : OFF));
    render(<WebAccess />);
    expect(screen.getByText(WEB_NOTE)).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Web access Preview" })).toBeInTheDocument();
    expect(screen.getByText("Preview")).toHaveAttribute(
      "title",
      "A preview: it works over HTTPS with a certificate made on this computer, and has no sign-in beyond the pairing code.",
    );

    await userEvent.click(await screen.findByRole("button", { name: "Turn on web access" }));
    expect(api.setWebAccess).toHaveBeenLastCalledWith(true);
    expect(await screen.findByText(ON.links[0])).toBeInTheDocument();
    expect(screen.getByText(ON.links[1])).toBeInTheDocument();
    expect(screen.getByLabelText("Pairing code")).toHaveTextContent(ON.code);
    expect(screen.getByText(CERT_NOTE)).toBeInTheDocument();
    expect(screen.getByLabelText("Certificate fingerprint")).toHaveTextContent(PRINT);
    expect(
      screen.getByText(
        "Web access stops when you turn it off or quit Nyx Agent. After 30 minutes with no browser using it, the code changes and browsers pair again. Opening a link or QR code above remembers that browser, so it reconnects without pairing until you forget it on the Devices page.",
      ),
    ).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Turn off web access" }));
    expect(api.setWebAccess).toHaveBeenLastCalledWith(false);
    expect(await screen.findByRole("button", { name: "Turn on web access" })).toBeInTheDocument();
    expect(screen.queryByText(ON.links[0])).toBeNull();
  });

  it("warns that a paired browser can approve changes here", () => {
    api.getWebAccess.mockResolvedValue(OFF);
    render(<WebAccess />);
    expect(WEB_NOTE).toContain(
      "A paired browser can approve file changes and commands on this computer",
    );
    expect(screen.getByText(WEB_NOTE)).toBeInTheDocument();
  });

  it("shows a renewed code while web access is on", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const renewed: Shape = {
        on: true,
        code: "fedcba9876543210fedcba9876543210fedcba9876543210",
        links: ["http://127.0.0.1:4620/#code=fedcba9876543210fedcba9876543210fedcba9876543210"],
        fingerprint: PRINT,
      };
      api.getWebAccess.mockResolvedValueOnce(ON).mockResolvedValue(renewed);
      render(<WebAccess />);
      expect(await screen.findByLabelText("Pairing code")).toHaveTextContent(ON.code);
      expect(api.getWebAccess).toHaveBeenCalledTimes(1);

      await act(() => vi.advanceTimersByTimeAsync(REFRESH_MS));
      expect(api.getWebAccess).toHaveBeenCalledTimes(2);
      expect(screen.getByLabelText("Pairing code")).toHaveTextContent(renewed.code);
      expect(screen.getByText(renewed.links[0])).toBeInTheDocument();
      expect(screen.queryByText(ON.links[0])).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("stops re-reading the code once web access is off", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getWebAccess.mockResolvedValue(OFF);
      render(<WebAccess />);
      await screen.findByRole("button", { name: "Turn on web access" });
      await act(() => vi.advanceTimersByTimeAsync(REFRESH_MS * 3));
      expect(api.getWebAccess).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("says why web access didn't start", async () => {
    api.getWebAccess.mockResolvedValue(OFF);
    api.setWebAccess.mockRejectedValue("Web access couldn't start on port 4620: address in use");
    render(<WebAccess />);
    await userEvent.click(await screen.findByRole("button", { name: "Turn on web access" }));
    expect(
      await screen.findByText("Web access couldn't start on port 4620: address in use"),
    ).toBeInTheDocument();
  });

  it("renders one-scan QR SVG and switches between LAN and Tailscale targets", async () => {
    const lanSvg = "<svg xmlns='http://www.w3.org/2000/svg'><rect id='lan'/></svg>";
    const tsSvg = "<svg xmlns='http://www.w3.org/2000/svg'><rect id='ts'/></svg>";
    api.getWebAccess.mockResolvedValue({
      on: true,
      code: ON.code,
      links: [
        "https://192.168.1.20:4620/#code=0123456789abcdef0123456789abcdef0123456789abcdef",
        "https://100.104.28.72:4620/#code=0123456789abcdef0123456789abcdef0123456789abcdef",
        "http://127.0.0.1:41873/#code=0123456789abcdef0123456789abcdef0123456789abcdef",
      ],
      fingerprint: PRINT,
      qrSvg: lanSvg,
      targets: [
        {
          label: "LAN",
          url: "https://192.168.1.20:4620/#code=0123456789abcdef0123456789abcdef0123456789abcdef",
          qrSvg: lanSvg,
        },
        {
          label: "Tailscale",
          url: "https://100.104.28.72:4620/#code=0123456789abcdef0123456789abcdef0123456789abcdef",
          qrSvg: tsSvg,
        },
      ],
    });
    render(<WebAccess />);
    const qrImg = await screen.findByRole("img", { name: /QR code to open .* over LAN/i });
    expect(qrImg.getAttribute("src")).toContain(encodeURIComponent(lanSvg));
    expect(screen.getByText(/Scan with your phone's camera to open and pair over LAN\./)).toBeInTheDocument();

    await userEvent.click(screen.getByRole("tab", { name: "Tailscale" }));
    const tsImg = await screen.findByRole("img", { name: /QR code to open .* over Tailscale/i });
    expect(tsImg.getAttribute("src")).toContain(encodeURIComponent(tsSvg));
    expect(screen.getByText(/Scan with your phone's camera to open and pair over Tailscale\./)).toBeInTheDocument();
  });

  it("keeps LAN connections off by default and toggles them cleanly", async () => {
    api.getWebAccess.mockResolvedValue({ ...OFF, lanAllowed: false });
    api.setLanListeners.mockResolvedValue(true);
    render(<WebAccess />);

    const lanCheckbox = await screen.findByRole("checkbox", { name: LAN_LABEL });
    expect(lanCheckbox).not.toBeChecked();

    await userEvent.click(lanCheckbox);
    expect(api.setLanListeners).toHaveBeenLastCalledWith(true);

    api.setLanListeners.mockResolvedValue(false);
    await userEvent.click(lanCheckbox);
    expect(api.setLanListeners).toHaveBeenLastCalledWith(false);
  });

  it("reconciles web access to off when LAN restart stops the server and fails to restart", async () => {
    api.getWebAccess.mockResolvedValue({ ...ON, lanAllowed: false });
    api.setLanListeners.mockResolvedValueOnce(true);
    api.setWebAccess.mockResolvedValueOnce({ ...OFF, lanAllowed: true }).mockRejectedValueOnce("port 4620 busy");
    render(<WebAccess />);

    const lanCheckbox = await screen.findByRole("checkbox", { name: LAN_LABEL });
    await userEvent.click(lanCheckbox);
    expect(await screen.findByText("port 4620 busy")).toBeInTheDocument();
    expect(screen.queryByRole("img", { name: /QR code/i })).toBeNull();
    expect(screen.getByRole("button", { name: "Turn on web access" })).toBeInTheDocument();
  });

  it("copies a pairing link and the code through the shared helper", async () => {
    api.getWebAccess.mockResolvedValue(ON);
    render(<WebAccess />);
    await screen.findByLabelText("Pairing code");

    await userEvent.click(screen.getAllByRole("button", { name: COPY_LINK })[0]);
    expect(clipboard.copyText).toHaveBeenCalledWith(ON.links[0]);
    expect(await screen.findByRole("status")).toHaveTextContent(LINK_COPIED);

    await userEvent.click(screen.getByRole("button", { name: COPY_CODE }));
    expect(clipboard.copyText).toHaveBeenCalledWith(ON.code);
    expect(await screen.findByRole("status")).toHaveTextContent(CODE_COPIED);
  });

  it("announces when copy fails", async () => {
    api.getWebAccess.mockResolvedValue(ON);
    clipboard.copyText.mockResolvedValue(false);
    render(<WebAccess />);
    await screen.findByLabelText("Pairing code");
    await userEvent.click(screen.getByRole("button", { name: COPY_CODE }));
    expect(await screen.findByRole("status")).toHaveTextContent(COPY_FAILED);
  });

  it("shows Turning on… and blocks a second click while starting", async () => {
    let finish: ((value: Shape) => void) | undefined;
    api.getWebAccess.mockResolvedValue(OFF);
    api.setWebAccess.mockImplementation(
      () =>
        new Promise<Shape>((resolve) => {
          finish = resolve;
        }),
    );
    render(<WebAccess />);
    const onBtn = await screen.findByRole("button", { name: "Turn on web access" });
    await userEvent.click(onBtn);
    expect(await screen.findByRole("button", { name: TURNING_ON })).toBeDisabled();
    expect(screen.getByRole("status")).toHaveTextContent(TURNING_ON);
    expect(screen.getByRole("checkbox", { name: LAN_LABEL })).toBeDisabled();
    await userEvent.click(screen.getByRole("button", { name: TURNING_ON }));
    expect(api.setWebAccess).toHaveBeenCalledTimes(1);
    await act(async () => {
      finish?.(ON);
    });
    await waitFor(() => expect(screen.getByRole("button", { name: "Turn off web access" })).toBeEnabled());
  });

  it("shows Restarting… and disables controls while LAN restart runs", async () => {
    let finishLan: ((value: boolean) => void) | undefined;
    api.getWebAccess.mockResolvedValue({ ...ON, lanAllowed: false });
    api.setLanListeners.mockImplementation(
      () =>
        new Promise<boolean>((resolve) => {
          finishLan = resolve;
        }),
    );
    api.setWebAccess.mockResolvedValue({ ...ON, lanAllowed: true });
    render(<WebAccess />);
    const lanCheckbox = await screen.findByRole("checkbox", { name: LAN_LABEL });
    await userEvent.click(lanCheckbox);
    expect(await screen.findByRole("status")).toHaveTextContent(RESTARTING);
    expect(lanCheckbox).toBeDisabled();
    expect(screen.getByRole("button", { name: "Turn off web access" })).toBeDisabled();
    await act(async () => {
      finishLan?.(true);
    });
    await waitFor(() => expect(screen.getByRole("checkbox", { name: LAN_LABEL })).toBeEnabled());
  });
});
