import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ChannelKind, ChannelState, Channels as Shape, LinkQr, StartQr } from "./channelsApi";

const api = vi.hoisted(() => ({
  getChannels: vi.fn<() => Promise<Shape | null>>(),
  connectChannel: vi.fn<(kind: ChannelKind, token: string) => Promise<Shape | null>>(),
  disconnectChannel: vi.fn<(kind: ChannelKind) => Promise<Shape | null>>(),
  approveChannelCode: vi.fn<(code: string) => Promise<Shape | null>>(),
  getChannelPairingRequests: vi.fn<() => Promise<import("./channelsApi").PairingRequest[] | null>>(),
  approveChannelPairing: vi.fn<(id: string) => Promise<Shape | null>>(),
  ignoreChannelPairing: vi.fn<(id: string) => Promise<Shape | null>>(),
  markChannelPairingNotified: vi.fn<(ids: string[]) => Promise<null>>(),
  setChannelAsks: vi.fn<(kind: ChannelKind, sender: string, on: boolean) => Promise<Shape | null>>(),
  unpairChannelSender: vi.fn<(kind: ChannelKind, sender: string) => Promise<Shape | null>>(),
  addChannelWebhook: vi.fn<(name: string) => Promise<Shape | null>>(),
  removeChannelWebhook: vi.fn<(name: string) => Promise<Shape | null>>(),
  telegramQr: vi.fn<() => Promise<StartQr | null>>(),
  signalLinkStart: vi.fn<(number: string) => Promise<LinkQr | null>>(),
  signalLinkFinish: vi.fn<() => Promise<Shape | null>>(),
  allowEmailSender: vi.fn<(sender: string) => Promise<Shape | null>>(),
}));
vi.mock("./channelsApi", () => api);
vi.mock("./transport", async () => {
  const actual = await vi.importActual<typeof import("./transport")>("./transport");
  return { ...actual, subscribe: vi.fn(async () => () => {}), inShell: () => true };
});

const clip = vi.hoisted(() => ({ copyText: vi.fn<(text: string) => Promise<boolean>>() }));
vi.mock("./features/clipboard/copyText", () => clip);

import {
  CHANNELS_NOTE,
  Channels,
  COPIED_LABEL,
  COPY_LABEL,
  DISCONNECT_CHANNEL_DETAIL,
  LOAD_FAILED,
  QR_NOTE,
  QR_POLL_MS,
  REFRESH_LABEL,
  REMOVE_WEBHOOK_DETAIL,
  SIGNAL_QR_NOTE,
} from "./Channels";

const row = (kind: ChannelKind, name: string, live: boolean, setupLabel = `${name} bot token`): ChannelState => ({
  kind,
  name,
  setupLabel,
  setupHint: live ? "Paste the token." : "Coming next.",
  live,
  connected: false,
  running: false,
  problem: null,
});

const none: Shape = {
  channels: [
    row("telegram", "Telegram", true),
    row("discord", "Discord", true),
    row("slack", "Slack", false, "Slack tokens"),
    row("signal", "Signal", false, "Signal"),
    row("email", "Email", false, "Email"),
  ],
  pending: [],
  paired: [],
  webhooks: [],
  recent: [],
  newSecret: null,
  status: null,
};

const TOKEN = "123456789:AAabcdefghijklmnopqrstuvwxyz0123456";

describe("Phone and chat apps", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    clip.copyText.mockReset().mockResolvedValue(true);
    api.getChannelPairingRequests.mockResolvedValue([]);
    api.markChannelPairingNotified.mockResolvedValue(null);
  });

  const livePending = (label = "@user") => ({
    id: "req-1",
    channel: "telegram" as const,
    channelName: "Telegram",
    label,
    expiresMs: Date.now() + 60 * 60 * 1000,
    notified: false,
  });

  afterEach(() => {
    vi.useRealTimers();
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" });
  });

  it("stays hidden in the web app", async () => {
    api.getChannels.mockResolvedValue(null);
    const { container } = render(<Channels />);
    await waitFor(() => expect(api.getChannels).toHaveBeenCalledTimes(1));
    expect(container.textContent).toBe("");
  });

  it("shows a pairing QR for a connected Telegram bot, and a new one on asking", async () => {
    const connected: Shape = {
      ...none,
      channels: none.channels.map((ch) => (ch.live ? { ...ch, connected: true, running: true } : ch)),
    };
    api.getChannels.mockResolvedValue(connected);
    api.telegramQr
      .mockResolvedValueOnce({ link: "https://t.me/my_app_bot?start=aaa", svg: "<svg>one</svg>", expiresMs: 1 })
      .mockResolvedValueOnce({ link: "https://t.me/my_app_bot?start=bbb", svg: "<svg>two</svg>", expiresMs: 2 });
    render(<Channels />);
    // Only Telegram has a QR; Discord pairs by code.
    expect(await screen.findAllByRole("button", { name: "Pair a phone with a QR code" })).toHaveLength(1);
    await userEvent.click(screen.getByRole("button", { name: "Pair a phone with a QR code" }));
    const figure = await screen.findByRole("figure", { name: "Telegram pairing QR code" });
    const img = screen.getByRole("img", { name: "QR code that opens the bot in Telegram and pairs your phone" });
    expect(img.getAttribute("src")).toBe(`data:image/svg+xml;charset=utf-8,${encodeURIComponent("<svg>one</svg>")}`);
    expect(figure.textContent).toContain(QR_NOTE);
    expect(figure.textContent).toContain("https://t.me/my_app_bot?start=aaa");
    await userEvent.click(screen.getByRole("button", { name: "Show a new QR code" }));
    expect(await screen.findByText("https://t.me/my_app_bot?start=bbb")).toBeTruthy();
    expect(api.telegramQr).toHaveBeenCalledTimes(2);
    await userEvent.click(screen.getByRole("button", { name: "Hide QR code" }));
    expect(screen.queryByRole("figure", { name: "Telegram pairing QR code" })).toBeNull();
  });

  it("says why when the QR can't be made", async () => {
    api.getChannels.mockResolvedValue({
      ...none,
      channels: [{ ...none.channels[0], connected: true, running: true }, ...none.channels.slice(1)],
    });
    api.telegramQr.mockRejectedValue("Telegram refused the bot token. Paste it again from BotFather.");
    render(<Channels />);
    await userEvent.click(await screen.findByRole("button", { name: "Pair a phone with a QR code" }));
    expect(await screen.findByText(/Telegram refused the bot token/)).toBeTruthy();
    expect(screen.queryByRole("figure", { name: "Telegram pairing QR code" })).toBeNull();
  });

  it("connects a bot and clears the token from the page", async () => {
    api.getChannels.mockResolvedValue(none);
    api.connectChannel.mockResolvedValue({
      ...none,
      channels: [{ ...none.channels[0], connected: true, running: true }, ...none.channels.slice(1)],
      status: "Connected Telegram as @my_app_bot. Strangers who message it get a pairing code.",
    });
    render(<Channels />);
    const input = (await screen.findByLabelText("Telegram bot token")) as HTMLInputElement;
    expect(input.type).toBe("password");
    await userEvent.type(input, TOKEN);
    await userEvent.click(screen.getAllByRole("button", { name: "Connect" })[0]);
    expect(api.connectChannel).toHaveBeenCalledWith("telegram", TOKEN);
    expect(
      await screen.findByText("Connected Telegram as @my_app_bot. Strangers who message it get a pairing code."),
    ).toBeTruthy();
    expect(screen.getByText("Listening for messages")).toBeTruthy();
    expect(screen.queryByLabelText("Telegram bot token")).toBeNull();
  });

  it("links Signal from a QR for the typed number, and hides the QR when the phone is done", async () => {
    const signalLive: Shape = {
      ...none,
      channels: none.channels.map((ch) =>
        ch.kind === "signal" ? { ...ch, live: true, setupLabel: "Signal number" } : ch,
      ),
    };
    api.getChannels.mockResolvedValue(signalLive);
    api.signalLinkStart.mockResolvedValue({ svg: "<svg>link</svg>", account: "+15551234567" });
    let finish: (next: Shape) => void = () => {};
    api.signalLinkFinish.mockReturnValue(new Promise((done) => (finish = done)));
    render(<Channels />);
    const input = (await screen.findByLabelText("Signal number")) as HTMLInputElement;
    expect(input.type).toBe("tel");
    const link = screen.getByRole("button", { name: "Link with a QR code" });
    expect(link).toBeDisabled();
    await userEvent.type(input, "+1 555 123 4567");
    await userEvent.click(link);
    expect(api.signalLinkStart).toHaveBeenCalledWith("+1 555 123 4567");
    const figure = await screen.findByRole("figure", { name: "Signal link QR code" });
    expect(figure.textContent).toContain(SIGNAL_QR_NOTE);
    expect(screen.getByRole("img", { name: "QR code that links this computer to Signal for +15551234567" })).toBeTruthy();
    finish({
      ...signalLive,
      channels: signalLive.channels.map((ch) => (ch.kind === "signal" ? { ...ch, connected: true, running: true } : ch)),
      status: "Connected Signal as +15551234567. Only your Note to Self is read, and answers go back there.",
    });
    expect(await screen.findByText(/Connected Signal as \+15551234567/)).toBeTruthy();
    expect(screen.queryByRole("figure", { name: "Signal link QR code" })).toBeNull();
  });

  it("connects email with the address and app password, and keeps the address if it fails", async () => {
    const emailLive: Shape = {
      ...none,
      channels: none.channels.map((ch) =>
        ch.kind === "email" ? { ...ch, live: true, setupLabel: "Email address" } : ch,
      ),
    };
    api.getChannels.mockResolvedValue(emailLive);
    api.connectChannel.mockRejectedValueOnce("The mail server didn't accept the address and app password.");
    render(<Channels />);
    const address = (await screen.findByLabelText("Email address")) as HTMLInputElement;
    const password = screen.getByLabelText("App password") as HTMLInputElement;
    expect(password.type).toBe("password");
    const card = screen.getByRole("listitem", { name: "Email" });
    const connect = card.querySelector("button[type=submit]") as HTMLButtonElement;
    await userEvent.type(address, "me@example.org");
    expect(connect.disabled).toBe(true);
    await userEvent.type(password, "abcd efgh");
    await userEvent.click(connect);
    expect(api.connectChannel).toHaveBeenCalledWith("email", "me@example.org abcd efgh");
    expect(await screen.findByText(/didn't accept the address and app password/)).toBeTruthy();
    expect(address.value).toBe("me@example.org");
    expect(password.value).toBe("");
  });

  it("allows an email sender once email is connected", async () => {
    const connected: Shape = {
      ...none,
      channels: none.channels.map((ch) =>
        ch.kind === "email" ? { ...ch, live: true, connected: true, running: true, setupLabel: "Email address" } : ch,
      ),
    };
    api.getChannels.mockResolvedValue(connected);
    api.allowEmailSender.mockResolvedValue({
      ...connected,
      paired: [{ channel: "email", sender: "jane@example.com", asks: false, reachable: false }],
      status: "Mail from jane@example.com now reaches you here when its server vouches for it.",
    });
    render(<Channels />);
    const box = await screen.findByLabelText("Allow a sender");
    await userEvent.type(box, "jane@example.com ");
    await userEvent.click(screen.getByRole("button", { name: "Allow" }));
    expect(api.allowEmailSender).toHaveBeenCalledWith("jane@example.com");
    expect(await screen.findByRole("button", { name: "Unpair jane@example.com on Email" })).toBeTruthy();
    expect((box as HTMLInputElement).value).toBe("");
  });

  it("says why a Signal link failed and takes the QR down", async () => {
    api.getChannels.mockResolvedValue({
      ...none,
      channels: none.channels.map((ch) => (ch.kind === "signal" ? { ...ch, live: true, setupLabel: "Signal number" } : ch)),
    });
    api.signalLinkStart.mockResolvedValue({ svg: "<svg>link</svg>", account: "+15551234567" });
    api.signalLinkFinish.mockRejectedValue("That phone is signed in to +15559876543, not +15551234567.");
    render(<Channels />);
    await userEvent.type(await screen.findByLabelText("Signal number"), "+15551234567");
    await userEvent.click(screen.getByRole("button", { name: "Link with a QR code" }));
    expect(await screen.findByText(/That phone is signed in to \+15559876543/)).toBeTruthy();
    expect(screen.queryByRole("figure", { name: "Signal link QR code" })).toBeNull();
    expect((screen.getByLabelText("Signal number") as HTMLInputElement).value).toBe("+15551234567");
  });

  it("lists every kind from the table and offers setup only for live ones", async () => {
    api.getChannels.mockResolvedValue(none);
    render(<Channels />);
    for (const name of ["Telegram", "Discord", "Slack", "Signal", "Email"]) {
      expect(await screen.findByRole("listitem", { name })).toBeTruthy();
    }
    expect(screen.getAllByText("Coming next")).toHaveLength(3);
    expect(screen.getAllByText("Not connected")).toHaveLength(2);
    expect(screen.getAllByRole("button", { name: "Connect" })).toHaveLength(2);
    expect(screen.queryByLabelText("Slack tokens")).toBeNull();
  });

  it("pairs a waiting sender by code, shows a wrong code, and unpairs", async () => {
    api.getChannels.mockResolvedValue({
      ...none,
      pending: [{ id: "req-1", channel: "telegram", label: "@user", expiresMs: Date.now() + 60_000 }],
    });
    api.getChannelPairingRequests.mockResolvedValue([livePending()]);
    api.approveChannelCode.mockRejectedValueOnce("That code doesn't match anyone waiting. Codes last an hour.");
    api.approveChannelCode.mockResolvedValueOnce({
      ...none,
      paired: [{ channel: "telegram", sender: "777", asks: false, reachable: false }],
      status: "Paired @user on Telegram.",
    });
    api.unpairChannelSender.mockResolvedValue({ ...none, status: "Unpaired 777 on Telegram." });
    render(<Channels />);
    expect(await screen.findByRole("button", { name: "Pair @user on Telegram" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Ignore @user on Telegram" })).toBeTruthy();

    await userEvent.type(screen.getByLabelText("Pairing code"), "WRONG-0000");
    await userEvent.click(screen.getByRole("button", { name: /^Pair$/ }));
    expect(await screen.findByText("That code doesn't match anyone waiting. Codes last an hour.")).toBeTruthy();
    expect((screen.getByLabelText("Pairing code") as HTMLInputElement).value).toBe("WRONG-0000");

    await userEvent.clear(screen.getByLabelText("Pairing code"));
    await userEvent.type(screen.getByLabelText("Pairing code"), " abcd-1234 ");
    await userEvent.click(screen.getByRole("button", { name: /^Pair$/ }));
    expect(api.approveChannelCode).toHaveBeenLastCalledWith("abcd-1234");
    expect(await screen.findByText("Paired @user on Telegram.")).toBeTruthy();
    expect((screen.getByLabelText("Pairing code") as HTMLInputElement).value).toBe("");

    api.setChannelAsks.mockResolvedValue({
      ...none,
      paired: [{ channel: "telegram", sender: "777", asks: true, reachable: false }],
      status: "Approval asks for 777 on Telegram start once they write to the bot.",
    });
    const asks = screen.getByRole("button", { name: "Approval asks for 777 on Telegram" });
    expect(asks.textContent).toBe("Send approval asks");
    await userEvent.click(asks);
    expect(api.setChannelAsks).toHaveBeenCalledWith("telegram", "777", true);
    expect(await screen.findByText("Approval asks for 777 on Telegram start once they write to the bot.")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Approval asks for 777 on Telegram" }).textContent).toBe(
      "Stop approval asks",
    );
    expect(screen.getByText("· asks start once they write to the bot")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Unpair 777 on Telegram" }));
    expect(api.unpairChannelSender).toHaveBeenCalledWith("telegram", "777");
    expect(await screen.findByText("Unpaired 777 on Telegram.")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Unpair 777 on Telegram" })).toBeNull();
  });

  it("leads with a guided Easiest: Telegram path before other chat apps and jumps on focusTrigger", async () => {
    api.getChannels.mockResolvedValue(none);
    const scrollIntoView = vi.fn();
    Element.prototype.scrollIntoView = scrollIntoView;
    const { rerender } = render(<Channels focusTrigger={0} />);
    const easiestList = await screen.findByRole("list", { name: "Easiest: Telegram" });
    const otherList = screen.getByRole("list", { name: "Other chat apps" });
    expect(easiestList.compareDocumentPosition(otherList) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(easiestList).toHaveTextContent("Easiest: Telegram");
    expect(easiestList).toHaveTextContent("@BotFather");
    expect(easiestList).toHaveTextContent("/newbot");
    expect(otherList).toHaveTextContent("Discord");

    rerender(<Channels focusTrigger={1} />);
    await waitFor(() => expect(scrollIntoView).toHaveBeenCalledTimes(1));
    expect(document.getElementById("channels")).toHaveFocus();
  });

  it("folds Webhooks and HMAC details under a collapsed Developer disclosure, shows a new webhook's secret once, and removes it", async () => {
    const secret = "ab".repeat(32);
    const deploys = { name: "deploys", enabled: true, filters: 0, path: "/v1/hook/deploys" };
    api.getChannels.mockResolvedValue(none);
    api.addChannelWebhook.mockResolvedValue({
      ...none,
      webhooks: [deploys],
      newSecret: secret,
      status: "Added deploys. Copy the secret now: it isn't shown again.",
    });
    api.removeChannelWebhook.mockResolvedValue({ ...none, status: "Removed deploys. Its secret no longer works." });
    render(<Channels />);
    const developer = await screen.findByText("Developer");
    expect(developer.closest("details")).not.toHaveAttribute("open");
    expect(screen.queryByLabelText("Webhook name")).toBeNull();
    expect(screen.queryByText(/HMAC-SHA256/)).toBeNull();

    await userEvent.click(developer);
    expect(developer.closest("details")).toHaveAttribute("open");
    expect(screen.getByText(/HMAC-SHA256/)).toBeInTheDocument();
    await userEvent.type(screen.getByLabelText("Webhook name"), "deploys");
    await userEvent.click(screen.getByRole("button", { name: "Add webhook" }));
    expect(api.addChannelWebhook).toHaveBeenCalledWith("deploys");
    expect(await screen.findByText(secret)).toBeTruthy();
    expect(screen.getByText("POST /v1/hook/deploys")).toBeTruthy();

    await userEvent.click(screen.getByRole("button", { name: "Remove webhook deploys" }));
    // Removing asks first, and Keep leaves the webhook alone.
    expect(api.removeChannelWebhook).not.toHaveBeenCalled();
    const ask = screen.getByRole("group", { name: "Remove webhook deploys?" });
    expect(ask).toHaveTextContent(REMOVE_WEBHOOK_DETAIL);
    await userEvent.click(within(ask).getByRole("button", { name: "Keep" }));
    expect(screen.queryByRole("group", { name: "Remove webhook deploys?" })).toBeNull();
    expect(api.removeChannelWebhook).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Remove webhook deploys" }));
    await userEvent.click(
      within(screen.getByRole("group", { name: "Remove webhook deploys?" })).getByRole("button", { name: "Remove" }),
    );
    expect(api.removeChannelWebhook).toHaveBeenCalledWith("deploys");
    expect(await screen.findByText("Removed deploys. Its secret no longer works.")).toBeTruthy();
    expect(screen.queryByText(secret)).toBeNull();
  });

  it("says the apps couldn't load and loads them again on Try again", async () => {
    api.getChannels.mockRejectedValueOnce("The hub isn't running.").mockResolvedValueOnce(none);
    render(<Channels />);
    const error = await screen.findByRole("status");
    expect(error).toHaveTextContent(`${LOAD_FAILED} The hub isn't running.`);
    expect(screen.getByRole("heading", { name: "Phone and chat apps" })).toBeTruthy();
    expect(screen.queryByRole("list", { name: "Easiest: Telegram" })).toBeNull();

    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(api.getChannels).toHaveBeenCalledTimes(2);
    expect(await screen.findByRole("list", { name: "Easiest: Telegram" })).toBeTruthy();
    expect(screen.queryByText(LOAD_FAILED, { exact: false })).toBeNull();
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  });

  it("asks before disconnecting a channel, and Keep leaves it connected", async () => {
    const connected: Shape = {
      ...none,
      channels: none.channels.map((ch) => (ch.kind === "telegram" ? { ...ch, connected: true, running: true } : ch)),
    };
    api.getChannels.mockResolvedValue(connected);
    api.disconnectChannel.mockResolvedValue({ ...none, status: "Disconnected Telegram." });
    render(<Channels />);
    await userEvent.click(await screen.findByRole("button", { name: "Disconnect" }));
    expect(api.disconnectChannel).not.toHaveBeenCalled();
    const ask = screen.getByRole("group", { name: "Disconnect Telegram?" });
    expect(ask).toHaveTextContent(DISCONNECT_CHANNEL_DETAIL);

    await userEvent.click(within(ask).getByRole("button", { name: "Keep" }));
    expect(screen.queryByRole("group", { name: "Disconnect Telegram?" })).toBeNull();
    expect(screen.getByText("Listening for messages")).toBeTruthy();
    expect(api.disconnectChannel).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Disconnect" }));
    await userEvent.click(
      within(screen.getByRole("group", { name: "Disconnect Telegram?" })).getByRole("button", { name: "Disconnect" }),
    );
    expect(api.disconnectChannel).toHaveBeenCalledWith("telegram");
    expect(await screen.findByText("Disconnected Telegram.")).toBeTruthy();
  });

  it("shows the status line right under the intro, above the chat apps", async () => {
    api.getChannels.mockResolvedValue({
      ...none,
      pending: [{ channel: "telegram", code: "ABCD-1234", label: "@user", expiresMs: 1 }],
    });
    api.approveChannelCode.mockResolvedValue({ ...none, status: "Paired @user on Telegram." });
    render(<Channels />);
    await userEvent.type(await screen.findByLabelText("Pairing code"), "ABCD-1234");
    await userEvent.click(screen.getByRole("button", { name: "Pair" }));
    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("Paired @user on Telegram.");
    expect(status.previousElementSibling).toHaveTextContent(CHANNELS_NOTE);
    const easiest = screen.getByRole("list", { name: "Easiest: Telegram" });
    expect(status.compareDocumentPosition(easiest) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("copies the Telegram pairing link through copyText and flashes Copied", async () => {
    const connected: Shape = {
      ...none,
      channels: none.channels.map((ch) => (ch.kind === "telegram" ? { ...ch, connected: true, running: true } : ch)),
    };
    api.getChannels.mockResolvedValue(connected);
    api.telegramQr.mockResolvedValue({
      link: "https://t.me/my_app_bot?start=aaa",
      svg: "<svg>one</svg>",
      expiresMs: 1,
    });
    render(<Channels />);
    await userEvent.click(await screen.findByRole("button", { name: "Pair a phone with a QR code" }));
    await userEvent.click(await screen.findByRole("button", { name: "Copy Telegram link" }));
    expect(clip.copyText).toHaveBeenCalledWith("https://t.me/my_app_bot?start=aaa");
    expect(screen.getByRole("button", { name: "Copy Telegram link" })).toHaveTextContent(COPIED_LABEL);
  });

  it("copies a new webhook secret through copyText and flashes Copied", async () => {
    const secret = "ab".repeat(32);
    api.getChannels.mockResolvedValue(none);
    api.addChannelWebhook.mockResolvedValue({
      ...none,
      webhooks: [{ name: "deploys", enabled: true, filters: 0, path: "/v1/hook/deploys" }],
      newSecret: secret,
      status: "Added deploys. Copy the secret now: it isn't shown again.",
    });
    render(<Channels />);
    await userEvent.click(await screen.findByText("Developer"));
    await userEvent.type(screen.getByLabelText("Webhook name"), "deploys");
    await userEvent.click(screen.getByRole("button", { name: "Add webhook" }));
    expect(await screen.findByText(secret)).toBeTruthy();
    await userEvent.click(screen.getByRole("button", { name: "Copy webhook secret" }));
    expect(clip.copyText).toHaveBeenCalledWith(secret);
    expect(screen.getByRole("button", { name: "Copy webhook secret" })).toHaveTextContent(COPIED_LABEL);
    expect(screen.getByRole("button", { name: "Copy webhook secret" }).textContent).not.toBe(COPY_LABEL);
  });

  it("reloads channels on Refresh so a new pairing request appears", async () => {
    api.getChannels.mockResolvedValue(none);
    api.getChannelPairingRequests.mockResolvedValue([]);
    render(<Channels />);
    expect(await screen.findByRole("button", { name: REFRESH_LABEL })).toBeTruthy();
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Pair @user on Telegram" })).toBeNull(),
    );
    api.getChannelPairingRequests.mockResolvedValue([livePending()]);
    await userEvent.click(screen.getByRole("button", { name: REFRESH_LABEL }));
    expect(api.getChannels).toHaveBeenCalledTimes(2);
    expect(await screen.findByRole("button", { name: "Pair @user on Telegram" })).toBeTruthy();
  });

  it("pairs and ignores from the Waiting to pair row without using the code form", async () => {
    api.getChannels.mockResolvedValue(none);
    api.getChannelPairingRequests.mockResolvedValue([livePending()]);
    api.approveChannelPairing.mockResolvedValue({
      ...none,
      paired: [{ channel: "telegram", sender: "777", asks: false, reachable: false }],
      status: "Paired @user on Telegram.",
    });
    render(<Channels />);
    await userEvent.click(await screen.findByRole("button", { name: "Pair @user on Telegram" }));
    expect(api.approveChannelPairing).toHaveBeenCalledWith("req-1");
    expect(await screen.findByText("Paired @user on Telegram.")).toBeTruthy();

    api.getChannelPairingRequests.mockResolvedValue([
      { ...livePending("@other"), id: "req-2" },
    ]);
    api.ignoreChannelPairing.mockResolvedValue({ ...none, status: "Ignored that pairing request." });
    await act(async () => {
      const { refreshPendingPairs } = await import("./features/channel-pairing/pendingPairs");
      await refreshPendingPairs();
    });
    await userEvent.click(await screen.findByRole("button", { name: "Ignore @other on Telegram" }));
    expect(api.ignoreChannelPairing).toHaveBeenCalledWith("req-2");
  });

  it("polls channels while a Telegram QR is shown, pauses when hidden, and stops on hide or unmount", async () => {
    const connected: Shape = {
      ...none,
      channels: none.channels.map((ch) => (ch.kind === "telegram" ? { ...ch, connected: true, running: true } : ch)),
    };
    api.getChannels.mockResolvedValue(connected);
    api.telegramQr.mockResolvedValue({
      link: "https://t.me/my_app_bot?start=aaa",
      svg: "<svg>one</svg>",
      expiresMs: 1,
    });
    const view = render(<Channels />);
    expect(await screen.findByRole("button", { name: "Pair a phone with a QR code" })).toBeTruthy();
    expect(api.getChannels).toHaveBeenCalledTimes(1);

    vi.useFakeTimers();
    fireEvent.click(screen.getByRole("button", { name: "Pair a phone with a QR code" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.getByRole("figure", { name: "Telegram pairing QR code" })).toBeTruthy();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(QR_POLL_MS);
    });
    expect(api.getChannels).toHaveBeenCalledTimes(2);

    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "hidden" });
    document.dispatchEvent(new Event("visibilitychange"));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(QR_POLL_MS * 3);
    });
    expect(api.getChannels).toHaveBeenCalledTimes(2);

    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await act(async () => {
      await Promise.resolve();
    });
    expect(api.getChannels).toHaveBeenCalledTimes(3);

    fireEvent.click(screen.getByRole("button", { name: "Hide QR code" }));
    expect(screen.queryByRole("figure", { name: "Telegram pairing QR code" })).toBeNull();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(QR_POLL_MS * 3);
    });
    expect(api.getChannels).toHaveBeenCalledTimes(3);

    fireEvent.click(screen.getByRole("button", { name: "Pair a phone with a QR code" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.getByRole("figure", { name: "Telegram pairing QR code" })).toBeTruthy();
    view.unmount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(QR_POLL_MS * 3);
    });
    expect(api.getChannels).toHaveBeenCalledTimes(3);
  });

  it("stops QR polling once a Telegram phone pairs", async () => {
    const connected: Shape = {
      ...none,
      channels: none.channels.map((ch) => (ch.kind === "telegram" ? { ...ch, connected: true, running: true } : ch)),
    };
    const paired: Shape = {
      ...connected,
      paired: [{ channel: "telegram", sender: "777", asks: false, reachable: true }],
    };
    api.getChannels.mockResolvedValueOnce(connected).mockResolvedValue(paired);
    api.telegramQr.mockResolvedValue({
      link: "https://t.me/my_app_bot?start=aaa",
      svg: "<svg>one</svg>",
      expiresMs: 1,
    });
    render(<Channels />);
    expect(await screen.findByRole("button", { name: "Pair a phone with a QR code" })).toBeTruthy();

    vi.useFakeTimers();
    fireEvent.click(screen.getByRole("button", { name: "Pair a phone with a QR code" }));
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.getByRole("figure", { name: "Telegram pairing QR code" })).toBeTruthy();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(QR_POLL_MS);
    });
    expect(screen.getByRole("button", { name: "Unpair 777 on Telegram" })).toBeTruthy();
    expect(screen.queryByRole("figure", { name: "Telegram pairing QR code" })).toBeNull();
    const calls = api.getChannels.mock.calls.length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(QR_POLL_MS * 3);
    });
    expect(api.getChannels).toHaveBeenCalledTimes(calls);
  });

  it("lists recent answers and their problems", async () => {
    api.getChannels.mockResolvedValue({
      ...none,
      recent: [
        { source: "Webhook", from: "deploys", text: "", answer: "", problem: "No model is set up.", doneMs: 6 },
        { source: "Telegram", from: "@user", text: "is the build done?", answer: "Yes, it passed.", problem: null, doneMs: 5 },
      ],
    });
    render(<Channels />);
    const list = await screen.findByRole("list", { name: "Recent answers" });
    expect(list.querySelectorAll("li").length).toBe(2);
    expect(screen.getByText("Webhook · deploys")).toBeTruthy();
    expect(screen.getByText("No model is set up.")).toBeTruthy();
    expect(screen.getByText("Telegram · @user")).toBeTruthy();
    expect(screen.getByText("is the build done?")).toBeTruthy();
    expect(screen.getByText("Yes, it passed.")).toBeTruthy();
  });
});
