import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity, useState } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { JoinQrTools, JoinVerifyPanel, ShareQrPanel } from "./QrPairSection";
import type {
  PairQrPayload,
  PairSessionState,
  PendingPairView,
  ShareQrView,
  VerificationSas,
  VerifiedJoinView,
} from "./syncApi";

const api = vi.hoisted(() => ({
  getShareQr: vi.fn<() => Promise<ShareQrView>>(),
  getSharePendingPair: vi.fn<() => Promise<PendingPairView | null>>(),
  confirmSharePair: vi.fn<(id: string, accept: boolean) => Promise<PendingPairView | null>>(),
  parsePairQr: vi.fn<(raw: string) => Promise<PairQrPayload>>(),
  pollVerifiedJoin: vi.fn<(id: string) => Promise<VerifiedJoinView>>(),
  confirmVerifiedJoin: vi.fn<(id: string, action: string) => Promise<VerifiedJoinView>>(),
}));

vi.mock("./syncApi", async (orig) => ({ ...(await orig<object>()), ...api }));

const URI = "nyx-pair://v1?addr=https%3A%2F%2F192.168.1.20%3A18766&code=K7M-2QX&fp=ab12cd34";
const SECRET = `backend echoed ${URI}`;

const SAS: VerificationSas = {
  emojis: ["🦊", "🐻", "🐺", "🦉", "🐢", "🐬", "🦋"],
  emojiLabels: ["fox", "bear", "wolf", "owl", "turtle", "dolphin", "butterfly"],
  numericCode: "4821-9034",
};

function pending(over: Partial<PendingPairView> = {}): PendingPairView {
  return {
    sessionId: "s1",
    peerId: "p1",
    peerName: "Laptop",
    state: "verifying",
    verification: SAS,
    localConfirmed: false,
    remoteConfirmed: false,
    expiresAt: 0,
    ...over,
  };
}

function joining(over: Partial<VerifiedJoinView> = {}): VerifiedJoinView {
  return {
    sessionId: "j1",
    address: "https://192.168.1.20:18766",
    hubId: "h1",
    hubName: "Desk",
    state: "verifying",
    verification: SAS,
    localConfirmed: false,
    remoteConfirmed: false,
    expiresAt: 0,
    ...over,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function advance(ms = 0) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

function setVisibility(state: DocumentVisibilityState) {
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
  Object.defineProperty(document, "hidden", { configurable: true, get: () => state === "hidden" });
  document.dispatchEvent(new Event("visibilitychange"));
}

/** Re-renders with fresh inline callbacks, the way Devices does. */
function ShareHost({ onPaired }: { onPaired: () => void }) {
  const [count, setCount] = useState(0);
  return (
    <>
      <button type="button" onClick={() => setCount((c) => c + 1)}>
        Rerender {count}
      </button>
      <ShareQrPanel
        shareOn
        shareCode="K7M2QX"
        onPaired={() => {
          onPaired();
          setCount((c) => c + 1);
        }}
      />
    </>
  );
}

function JoinHost({
  initial = joining(),
  onDone = () => {},
}: {
  initial?: VerifiedJoinView;
  onDone?: () => void;
}) {
  const [session, setSession] = useState<VerifiedJoinView | null>(initial);
  return session ? (
    <JoinVerifyPanel session={session} onUpdated={(next) => setSession(next)} onDone={() => onDone()} />
  ) : null;
}

const button = (name: string) => screen.getByRole("button", { name });

beforeEach(() => {
  vi.resetAllMocks();
  setVisibility("visible");
  api.getShareQr.mockResolvedValue({ uri: URI, svg: "<svg/>", code: "K7M2QX", address: "https://192.168.1.20:18766" });
  api.getSharePendingPair.mockResolvedValue(null);
  api.pollVerifiedJoin.mockImplementation(async (sessionId) => joining({ sessionId }));
  api.parsePairQr.mockImplementation(async (raw) => {
    if (!raw.startsWith("nyx-pair://v1?")) throw `Not a pairing code: ${raw}`;
    const query = new URLSearchParams(raw.slice("nyx-pair://v1?".length));
    return {
      version: 1,
      address: query.get("addr") ?? "",
      code: query.get("code") ?? "",
      certFp: query.get("fp"),
    };
  });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  delete window.BarcodeDetector;
  Reflect.deleteProperty(navigator, "mediaDevices");
  setVisibility("visible");
});

describe("pairing completion", () => {
  beforeEach(() => vi.useFakeTimers());

  it("notifies once per session across re-renders and repeated polls", async () => {
    const onPaired = vi.fn();
    api.getSharePendingPair.mockResolvedValue(pending({ state: "paired" }));
    render(<ShareHost onPaired={onPaired} />);
    await advance();
    expect(onPaired).toHaveBeenCalledTimes(1);

    fireEvent.click(button("Rerender 1"));
    fireEvent.click(button("Rerender 2"));
    await advance();
    expect(api.getSharePendingPair).toHaveBeenCalledTimes(1);

    await advance(4500);
    expect(api.getSharePendingPair).toHaveBeenCalledTimes(4);
    expect(onPaired).toHaveBeenCalledTimes(1);

    api.getSharePendingPair.mockResolvedValue(pending({ sessionId: "s2", state: "paired" }));
    await advance(3000);
    expect(onPaired).toHaveBeenCalledTimes(2);
  });

  it("does not restart the timer when the parent re-renders", async () => {
    render(<ShareHost onPaired={() => {}} />);
    await advance(1000);
    fireEvent.click(button("Rerender 0"));
    await advance(500);
    expect(api.getSharePendingPair).toHaveBeenCalledTimes(2);
  });

  it("notifies once when a decision and later polls both report paired", async () => {
    const onPaired = vi.fn();
    api.getSharePendingPair.mockResolvedValue(pending({ remoteConfirmed: true }));
    api.confirmSharePair.mockResolvedValue(pending({ state: "paired" }));
    render(<ShareHost onPaired={onPaired} />);
    await advance();

    const stale = deferred<PendingPairView | null>();
    api.getSharePendingPair.mockReturnValueOnce(stale.promise);
    await advance(1500);
    fireEvent.click(button("Codes match"));
    await advance();
    expect(api.confirmSharePair).toHaveBeenCalledWith("s1", true);
    expect(onPaired).toHaveBeenCalledTimes(1);

    stale.resolve(pending({ remoteConfirmed: true }));
    await advance();
    expect(screen.queryByRole("button", { name: "Codes match" })).toBeNull();

    api.getSharePendingPair.mockResolvedValue(pending({ state: "paired" }));
    await advance(3000);
    expect(onPaired).toHaveBeenCalledTimes(1);
  });

  it("notifies once when a poll reports paired before the decision returns", async () => {
    const onPaired = vi.fn();
    const answer = deferred<PendingPairView | null>();
    api.getSharePendingPair.mockResolvedValue(pending());
    api.confirmSharePair.mockReturnValue(answer.promise);
    render(<ShareHost onPaired={onPaired} />);
    await advance();
    fireEvent.click(button("Codes match"));
    api.getSharePendingPair.mockResolvedValue(pending({ state: "paired" }));
    await advance(1500);
    answer.resolve(pending({ state: "paired" }));
    await advance();
    expect(onPaired).toHaveBeenCalledTimes(1);
  });

  async function confirmInFlight() {
    const onPaired = vi.fn();
    const answer = deferred<PendingPairView | null>();
    api.getSharePendingPair.mockResolvedValue(pending({ remoteConfirmed: true }));
    api.confirmSharePair.mockReturnValue(answer.promise);
    const view = render(<ShareHost onPaired={onPaired} />);
    await advance();
    fireEvent.click(button("Codes match"));
    expect(api.confirmSharePair).toHaveBeenCalledWith("s1", true);
    const poll = async (next: PendingPairView | null) => {
      api.getSharePendingPair.mockResolvedValue(next);
      await advance(1500);
    };
    const finish = async (state: PairSessionState = "paired") => {
      answer.resolve(pending({ state, localConfirmed: true, remoteConfirmed: true }));
      await advance();
    };
    return { onPaired, view, poll, finish };
  }

  const newer = pending({ sessionId: "s2", peerName: "Tablet" });

  it("notifies once when a poll clears the session before the confirmation returns paired", async () => {
    const { onPaired, poll, finish } = await confirmInFlight();
    await poll(null);
    expect(screen.queryByRole("region")).toBeNull();
    expect(onPaired).not.toHaveBeenCalled();

    await finish();
    expect(onPaired).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("region")).toBeNull();

    await poll(pending({ state: "paired" }));
    await poll(null);
    expect(onPaired).toHaveBeenCalledTimes(1);
  });

  it("keeps a cleared session hidden when the confirmation is still waiting", async () => {
    const { onPaired, poll, finish } = await confirmInFlight();
    await poll(null);
    await finish("verifying");
    expect(screen.queryByRole("region")).toBeNull();
    expect(onPaired).not.toHaveBeenCalled();
  });

  it.each<[string, (PendingPairView | null)[]]>([
    ["replaces it", [newer]],
    ["replaces it and is then cleared", [newer, null]],
    ["follows an empty poll", [null, newer]],
  ])("drops an older confirmation when a newer session %s", async (_name, polls) => {
    const { onPaired, poll, finish } = await confirmInFlight();
    for (const next of polls) await poll(next);
    await finish();
    expect(onPaired).not.toHaveBeenCalled();
    expect(screen.queryByRole("region", { name: "Confirm pairing with Laptop" })).toBeNull();
    if (polls.at(-1)) expect(button("Codes match")).toBeEnabled();

    await poll({ ...newer, state: "paired" });
    expect(onPaired).toHaveBeenCalledTimes(1);
  });

  it.each<[string, PendingPairView | null]>([
    ["shown", pending({ remoteConfirmed: true })],
    ["cleared", null],
  ])("drops a confirmation for a %s session after unmount", async (_name, last) => {
    const { onPaired, view, poll, finish } = await confirmInFlight();
    await poll(last);
    view.unmount();
    await finish();
    expect(onPaired).not.toHaveBeenCalled();
  });

  it("finishes a join once when a poll and a decision overlap", async () => {
    const onDone = vi.fn();
    const onUpdated = vi.fn();
    const answer = deferred<VerifiedJoinView>();
    api.confirmVerifiedJoin.mockReturnValue(answer.promise);
    api.pollVerifiedJoin.mockResolvedValue(joining({ state: "paired" }));
    render(<JoinVerifyPanel session={joining()} onUpdated={onUpdated} onDone={onDone} />);
    fireEvent.click(button("Codes match"));
    await advance(3000);
    answer.resolve(joining({ state: "paired" }));
    await advance();
    expect(onDone).toHaveBeenCalledTimes(1);
  });

  it("finishes each join session once", async () => {
    const onDone = vi.fn();
    api.confirmVerifiedJoin.mockImplementation(async (sessionId) => joining({ sessionId, state: "paired" }));
    const view = render(<JoinVerifyPanel session={joining()} onUpdated={() => {}} onDone={onDone} />);
    fireEvent.click(button("Codes match"));
    await advance();
    view.rerender(<JoinVerifyPanel session={joining({ sessionId: "j2" })} onUpdated={() => {}} onDone={onDone} />);
    fireEvent.click(button("Codes match"));
    await advance();
    expect(onDone).toHaveBeenCalledTimes(2);
  });
});

describe("pairing polling", () => {
  beforeEach(() => vi.useFakeTimers());

  it.each([
    ["share", () => <ShareHost onPaired={() => {}} />, api.getSharePendingPair],
    ["join", () => <JoinHost />, api.pollVerifiedJoin],
  ] as const)("pauses the %s poller while hidden and polls once on return", async (_name, ui, poll) => {
    setVisibility("hidden");
    render(ui());
    await advance(6000);
    expect(poll).toHaveBeenCalledTimes(0);
    setVisibility("visible");
    await advance();
    expect(poll).toHaveBeenCalledTimes(1);
    await advance(1500);
    expect(poll).toHaveBeenCalledTimes(2);
    setVisibility("hidden");
    await advance(6000);
    expect(poll).toHaveBeenCalledTimes(2);
    setVisibility("visible");
    await advance();
    expect(poll).toHaveBeenCalledTimes(3);
  });

  it("polls the share side at once and the join side after one interval", async () => {
    render(
      <>
        <ShareHost onPaired={() => {}} />
        <JoinHost />
      </>,
    );
    await advance();
    expect(api.getSharePendingPair).toHaveBeenCalledTimes(1);
    expect(api.pollVerifiedJoin).toHaveBeenCalledTimes(0);
    await advance(1500);
    expect(api.pollVerifiedJoin).toHaveBeenCalledWith("j1");
  });

  it("skips ticks while a request is still pending", async () => {
    const share = deferred<PendingPairView | null>();
    const join = deferred<VerifiedJoinView>();
    api.getSharePendingPair.mockReturnValueOnce(share.promise);
    api.pollVerifiedJoin.mockReturnValueOnce(join.promise);
    render(
      <>
        <ShareHost onPaired={() => {}} />
        <JoinHost />
      </>,
    );
    await advance(4500);
    expect(api.getSharePendingPair).toHaveBeenCalledTimes(1);
    expect(api.pollVerifiedJoin).toHaveBeenCalledTimes(1);
    share.resolve(null);
    join.resolve(joining());
    await advance(1500);
    expect(api.getSharePendingPair).toHaveBeenCalledTimes(2);
    expect(api.pollVerifiedJoin).toHaveBeenCalledTimes(2);
  });

  it("ignores share answers after hiding or unmounting", async () => {
    const onPaired = vi.fn();
    const first = deferred<PendingPairView | null>();
    api.getSharePendingPair.mockReturnValueOnce(first.promise);
    const panel = (shown: boolean) => <ShareQrPanel shareOn shareCode="" shown={shown} onPaired={onPaired} />;
    const view = render(panel(true));
    await advance();
    view.rerender(panel(false));
    first.resolve(pending({ state: "paired" }));
    await advance(3000);
    expect(api.getSharePendingPair).toHaveBeenCalledTimes(1);

    const second = deferred<PendingPairView | null>();
    api.getSharePendingPair.mockReturnValueOnce(second.promise);
    view.rerender(panel(true));
    await advance();
    expect(api.getSharePendingPair).toHaveBeenCalledTimes(2);
    view.unmount();
    second.resolve(pending({ state: "paired" }));
    await advance();
    expect(onPaired).not.toHaveBeenCalled();
  });

  it("ignores join answers from an earlier session and after unmount", async () => {
    const onUpdated = vi.fn();
    const onDone = vi.fn();
    const first = deferred<VerifiedJoinView>();
    const second = deferred<VerifiedJoinView>();
    api.pollVerifiedJoin.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
    const panel = (sessionId: string) => (
      <JoinVerifyPanel session={joining({ sessionId })} onUpdated={onUpdated} onDone={onDone} />
    );
    const view = render(panel("j1"));
    await advance(1500);
    view.rerender(panel("j2"));
    first.resolve(joining({ state: "paired" }));
    await advance(1500);
    expect(api.pollVerifiedJoin).toHaveBeenLastCalledWith("j2");
    view.unmount();
    second.resolve(joining({ sessionId: "j2", state: "paired" }));
    await advance();
    expect(onUpdated).not.toHaveBeenCalled();
    expect(onDone).not.toHaveBeenCalled();
  });
});

describe("verification decisions", () => {
  const actions = [
    ["Codes match", "confirm", true, "Couldn't confirm pairing. Try again."],
    ["Do not match", "mismatch", false, "Couldn't reject pairing. Try again."],
    ["Cancel", "cancel", false, "Couldn't cancel pairing. Try again."],
  ] as const;

  async function expectRetryable(title: string, label: string, message: string, reject: () => void) {
    const card = await screen.findByRole("region", { name: title });
    const action = within(card).getByRole("button", { name: label });
    await userEvent.click(action);
    for (const [name] of actions) expect(within(card).getByRole("button", { name })).toBeDisabled();
    // Browsers drop focus from a button once it is disabled.
    document.body.tabIndex = -1;
    document.body.focus();
    document.body.removeAttribute("tabindex");

    await act(async () => reject());
    const alert = await within(card).findByRole("alert");
    expect(alert).toHaveTextContent(message);
    expect(card).not.toHaveTextContent("K7M-2QX");
    expect(card).toHaveTextContent("This device: Waiting · Other device: Waiting");
    for (const [name] of actions) expect(within(card).getByRole("button", { name })).toBeEnabled();
    expect(action).toHaveFocus();

    await userEvent.keyboard("{Enter}");
    expect(within(card).queryByRole("alert")).toBeNull();
  }

  it.each(actions)("shows a retryable share error when %s fails", async (label, _action, accept, message) => {
    const answer = deferred<PendingPairView | null>();
    api.getSharePendingPair.mockResolvedValue(pending());
    api.confirmSharePair.mockReturnValueOnce(answer.promise).mockResolvedValue(pending({ localConfirmed: true }));
    render(<ShareHost onPaired={() => {}} />);
    await expectRetryable("Confirm pairing with Laptop", label, message, () => answer.reject(SECRET));
    expect(api.confirmSharePair.mock.calls).toEqual([
      ["s1", accept],
      ["s1", accept],
    ]);
  });

  it.each(actions)("shows a retryable join error when %s fails", async (label, action, _accept, message) => {
    const answer = deferred<VerifiedJoinView>();
    api.confirmVerifiedJoin.mockReturnValueOnce(answer.promise).mockResolvedValue(joining({ localConfirmed: true }));
    render(<JoinHost />);
    await expectRetryable("Verify pairing with Desk", label, message, () => answer.reject(new Error(SECRET)));
    expect(api.confirmVerifiedJoin.mock.calls).toEqual([
      ["j1", action],
      ["j1", action],
    ]);
  });

  it("waits for the other device after confirming", async () => {
    api.confirmVerifiedJoin.mockResolvedValue(joining({ localConfirmed: true }));
    render(<JoinHost />);
    await userEvent.click(button("Codes match"));
    expect(await screen.findByRole("button", { name: "Waiting for other device…" })).toBeDisabled();
    expect(button("Cancel")).toBeEnabled();
  });

  it.each<[PairSessionState, string]>([
    ["paired", "Paired"],
    ["expired", "Pairing expired"],
    ["cancelled", "Pairing cancelled"],
    ["mismatch", "Codes did not match — pairing aborted"],
    ["too_many_attempts", "Too many attempts — start over"],
  ])("closes the actions once a session is %s", (state, label) => {
    render(<JoinHost initial={joining({ state })} />);
    expect(screen.getByRole("region")).toHaveTextContent(label);
    expect(screen.queryByRole("button", { name: "Codes match" })).toBeNull();
  });

  it("shows no verification card before a handshake", async () => {
    render(
      <>
        <ShareHost onPaired={() => {}} />
        <JoinHost initial={joining({ verification: null })} />
      </>,
    );
    expect(await screen.findByAltText("Scan this QR code from another device to pair")).toBeInTheDocument();
    expect(screen.queryByRole("region")).toBeNull();
  });
});

interface Pixels {
  width: number;
  height: number;
  data: Uint8ClampedArray;
}

let fixtureBytes: Uint8Array<ArrayBuffer>;
let fixture: Pixels;
const BLANK: Pixels = { width: 64, height: 64, data: new Uint8ClampedArray(64 * 64 * 4).fill(255) };

/** Reads the 8-bit grayscale, unfiltered fixture PNG. jsdom has no image decoder. */
async function loadFixture() {
  const fsPath = "node:fs";
  const zlibPath = "node:zlib";
  const fs = (await import(/* @vite-ignore */ fsPath)) as { readFileSync(path: string): Uint8Array };
  const zlib = (await import(/* @vite-ignore */ zlibPath)) as { inflateSync(data: Uint8Array): Uint8Array };
  fixtureBytes = new Uint8Array(fs.readFileSync("src/features/sync/fixtures/pair-qr.png"));
  const view = new DataView(fixtureBytes.buffer);
  const width = view.getUint32(16);
  const height = view.getUint32(20);
  const idat = fixtureBytes.subarray(41, 41 + view.getUint32(33));
  const rows = zlib.inflateSync(idat);
  const data = new Uint8ClampedArray(width * height * 4).fill(255);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const value = rows[y * (width + 1) + 1 + x];
      data.fill(value, (y * width + x) * 4, (y * width + x) * 4 + 3);
    }
  }
  fixture = { width, height, data };
}

/** Stands in for the browser's image and canvas APIs; jsQR itself runs for real. */
function stubImaging() {
  const files = new Map<string, Pixels>([
    ["pair-qr.png", fixture],
    ["blank.png", BLANK],
  ]);
  let frame: Pixels = BLANK;
  let drawn: Pixels = BLANK;
  const close = vi.fn();
  vi.stubGlobal("createImageBitmap", async (file: File) => {
    const pixels = files.get(file.name);
    if (!pixels) throw new Error("bad image");
    return { ...pixels, close };
  });
  const ctx = {
    fillStyle: "",
    fillRect: () => {},
    drawImage: (source: Pixels | HTMLVideoElement) => {
      drawn = source instanceof HTMLVideoElement ? frame : source;
    },
    getImageData: () => drawn,
  };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(ctx as never);
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
  Object.defineProperty(HTMLVideoElement.prototype, "videoWidth", { configurable: true, get: () => frame.width });
  Object.defineProperty(HTMLVideoElement.prototype, "videoHeight", { configurable: true, get: () => frame.height });
  return {
    close,
    show: (next: Pixels) => {
      frame = next;
    },
  };
}

function stubNative(detect: () => Promise<{ rawValue: string }[]>, formats = ["qr_code"]) {
  const spy = vi.fn(detect);
  window.BarcodeDetector = class {
    static getSupportedFormats = async () => formats;
    detect = spy;
  };
  return spy;
}

function fakeStream() {
  const tracks = [0, 1].map(() => {
    const track = Object.assign(new EventTarget(), {
      readyState: "live",
      stop: vi.fn(() => {
        track.readyState = "ended";
      }),
    });
    return track;
  });
  const stream = { getTracks: () => tracks } as unknown as MediaStream;
  const expectStopped = () => {
    for (const track of tracks) {
      expect(track.stop).toHaveBeenCalled();
      expect(track.readyState).toBe("ended");
    }
  };
  return { stream, tracks, expectStopped };
}

function stubCamera(kinds: string[] = ["videoinput"]) {
  const camera = fakeStream();
  const media = Object.assign(new EventTarget(), {
    kinds,
    getUserMedia: vi.fn(async () => camera.stream),
    enumerateDevices: vi.fn(async () => media.kinds.map((kind) => ({ kind }))),
  });
  Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: media });
  return { ...camera, media };
}

function Tools({ disabled = false, onDecoded = () => {} }: { disabled?: boolean; onDecoded?: (...args: unknown[]) => void }) {
  const [error, setError] = useState("");
  return (
    <>
      <JoinQrTools disabled={disabled} onDecoded={onDecoded} onError={setError} />
      <output>{error}</output>
    </>
  );
}

function importFile(name = "pair-qr.png") {
  const file = new File([fixtureBytes], name, { type: "image/png" });
  fireEvent.change(screen.getByLabelText("Import QR code image"), { target: { files: [file] } });
}

const DECODED = ["https://192.168.1.20:18766", "K7M-2QX", "ab12cd34"];
const INVALID = "That isn't a valid pairing QR code. Use the code shown on the other device.";
const SCAN_FAILED = "Camera scanning stopped. Import a QR image or enter the code manually.";

describe("QR import and scanning", () => {
  let imaging: ReturnType<typeof stubImaging>;

  beforeAll(loadFixture);
  beforeEach(() => {
    delete window.BarcodeDetector;
    imaging = stubImaging();
  });
  afterEach(() => {
    Reflect.deleteProperty(HTMLVideoElement.prototype, "videoWidth");
    Reflect.deleteProperty(HTMLVideoElement.prototype, "videoHeight");
  });

  async function startScan() {
    await userEvent.click(await screen.findByRole("button", { name: "Scan QR" }));
    await waitFor(() => expect(document.querySelector("video")).not.toBeNull());
  }

  it("decodes an imported image offline without BarcodeDetector", async () => {
    const fetchSpy = vi.fn();
    vi.stubGlobal("fetch", fetchSpy);
    const onDecoded = vi.fn();
    render(<Tools onDecoded={onDecoded} />);
    importFile();
    expect(button("Reading QR image…")).toHaveAttribute("aria-busy", "true");
    await waitFor(() => expect(onDecoded).toHaveBeenCalledWith(...DECODED));
    expect(api.parsePairQr).toHaveBeenCalledWith(URI);
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(imaging.close).toHaveBeenCalledTimes(1);
    expect(button("Import QR image")).toBeEnabled();
  });

  it("prefers a native detector that supports QR codes", async () => {
    stubNative(async () => [{ rawValue: "nyx-pair://v1?addr=https%3A%2F%2F10.0.0.2&code=ABC-DEF" }]);
    const onDecoded = vi.fn();
    render(<Tools onDecoded={onDecoded} />);
    importFile();
    await waitFor(() => expect(onDecoded).toHaveBeenCalledWith("https://10.0.0.2", "ABC-DEF", null));
  });

  it("falls back when the native detector lacks QR support", async () => {
    const detect = stubNative(async () => [{ rawValue: "other" }], ["ean_13"]);
    const onDecoded = vi.fn();
    render(<Tools onDecoded={onDecoded} />);
    importFile();
    await waitFor(() => expect(onDecoded).toHaveBeenCalledWith(...DECODED));
    expect(detect).not.toHaveBeenCalled();
  });

  it("falls back when native detection fails", async () => {
    stubNative(async () => {
      throw new Error("unsupported");
    });
    const onDecoded = vi.fn();
    render(<Tools onDecoded={onDecoded} />);
    importFile();
    await waitFor(() => expect(onDecoded).toHaveBeenCalledWith(...DECODED));
  });

  it("reports an image with no QR code", async () => {
    render(<Tools />);
    importFile("blank.png");
    expect(await screen.findByText("No QR code found in that image.")).toBeInTheDocument();
    expect(api.parsePairQr).not.toHaveBeenCalled();
  });

  it("reports an unreadable image", async () => {
    vi.stubGlobal(
      "Image",
      class {
        onerror: (() => void) | null = null;
        set src(_url: string) {
          queueMicrotask(() => this.onerror?.());
        }
      },
    );
    render(<Tools />);
    importFile("broken.png");
    expect(await screen.findByText("Couldn't read that QR image.")).toBeInTheDocument();
  });

  it("hides Scan QR without getUserMedia and keeps import", async () => {
    render(<Tools />);
    await act(async () => {});
    expect(screen.queryByRole("button", { name: "Scan QR" })).toBeNull();
    expect(button("Import QR image")).toBeEnabled();
  });

  it("follows cameras being connected and removed without opening one", async () => {
    const { media } = stubCamera(["audioinput"]);
    const remove = vi.spyOn(media, "removeEventListener");
    const view = render(<Tools />);
    await act(async () => {});
    expect(screen.queryByRole("button", { name: "Scan QR" })).toBeNull();
    expect(button("Import QR image")).toBeEnabled();

    media.kinds = ["audioinput", "videoinput"];
    act(() => void media.dispatchEvent(new Event("devicechange")));
    expect(await screen.findByRole("button", { name: "Scan QR" })).toBeEnabled();

    media.kinds = [];
    act(() => void media.dispatchEvent(new Event("devicechange")));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Scan QR" })).toBeNull());
    expect(media.getUserMedia).not.toHaveBeenCalled();

    view.unmount();
    expect(remove).toHaveBeenCalledWith("devicechange", expect.any(Function));
  });

  it("keeps Scan QR when listing cameras fails and explains a failed open", async () => {
    const { media } = stubCamera();
    media.enumerateDevices.mockRejectedValue(new Error("nope"));
    media.getUserMedia.mockRejectedValue(new DOMException("busy", "NotReadableError"));
    render(<Tools />);
    await userEvent.click(await screen.findByRole("button", { name: "Scan QR" }));
    expect(
      await screen.findByText("Couldn't open the camera. Import a QR image or enter the code manually."),
    ).toBeInTheDocument();
    expect(button("Scan QR")).toBeEnabled();
  });

  it("explains denied camera permission", async () => {
    const { media } = stubCamera();
    media.getUserMedia.mockRejectedValue(new DOMException("denied", "NotAllowedError"));
    render(<Tools />);
    await userEvent.click(await screen.findByRole("button", { name: "Scan QR" }));
    expect(
      await screen.findByText("Camera access was denied. Import a QR image or enter the code manually."),
    ).toBeInTheDocument();
  });

  it("decodes a camera frame and stops every track", async () => {
    const camera = stubCamera();
    const onDecoded = vi.fn();
    render(<Tools onDecoded={onDecoded} />);
    await startScan();
    imaging.show(fixture);
    await waitFor(() => expect(onDecoded).toHaveBeenCalledWith(...DECODED), { timeout: 3000 });
    camera.expectStopped();
    expect(document.querySelector("video")).toBeNull();
  });

  it("stops every track after an invalid pairing QR and hides its contents", async () => {
    const camera = stubCamera();
    stubNative(async () => [{ rawValue: "https://example.com/?code=SECRET1" }]);
    render(<Tools />);
    await startScan();
    expect(await screen.findByText(INVALID)).toBeInTheDocument();
    camera.expectStopped();
    expect(document.body).not.toHaveTextContent("SECRET1");
    expect(button("Scan QR")).toBeEnabled();
  });

  it("stops every track on unmount", async () => {
    const camera = stubCamera();
    const view = render(<Tools />);
    await startScan();
    view.unmount();
    camera.expectStopped();
  });

  it("stops every track when the tools are disabled", async () => {
    const camera = stubCamera();
    const view = render(<Tools />);
    await startScan();
    view.rerender(<Tools disabled />);
    camera.expectStopped();
    expect(document.querySelector("video")).toBeNull();
  });

  it("stops every track when the page is hidden", async () => {
    const camera = stubCamera();
    const page = (mode: "visible" | "hidden") => (
      <Activity mode={mode}>
        <Tools />
      </Activity>
    );
    const view = render(page("visible"));
    await startScan();
    view.rerender(page("hidden"));
    camera.expectStopped();
    view.rerender(page("visible"));
    expect(button("Scan QR")).toBeEnabled();
  });

  it("stops every track when decoding fails", async () => {
    const camera = stubCamera();
    vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
    render(<Tools />);
    await startScan();
    expect(await screen.findByText(SCAN_FAILED)).toBeInTheDocument();
    camera.expectStopped();
  });

  it("stops every track when the camera disconnects", async () => {
    const camera = stubCamera();
    render(<Tools />);
    await startScan();
    act(() => void camera.tracks[0].dispatchEvent(new Event("ended")));
    expect(await screen.findByText(SCAN_FAILED)).toBeInTheDocument();
    camera.expectStopped();
  });

  it.each(["stop", "unmount"])("stops a stream that arrives after %s", async (exit) => {
    const camera = stubCamera();
    const late = deferred<MediaStream>();
    camera.media.getUserMedia.mockReturnValue(late.promise);
    const view = render(<Tools />);
    await userEvent.click(await screen.findByRole("button", { name: "Scan QR" }));
    if (exit === "stop") await userEvent.click(button("Stop camera"));
    else view.unmount();
    await act(async () => late.resolve(camera.stream));
    camera.expectStopped();
    expect(document.querySelector("video")).toBeNull();
  });

  it("runs only the newest scan loop after a restart", async () => {
    const camera = stubCamera();
    const second = fakeStream();
    camera.media.getUserMedia.mockResolvedValueOnce(camera.stream).mockResolvedValueOnce(second.stream);
    const slow = deferred<{ rawValue: string }[]>();
    const detect = stubNative(async () => []);
    detect.mockReturnValueOnce(slow.promise);
    const onDecoded = vi.fn();
    render(<Tools onDecoded={onDecoded} />);
    await screen.findByRole("button", { name: "Scan QR" });

    vi.useFakeTimers();
    fireEvent.click(button("Scan QR"));
    await advance();
    await advance(400);
    expect(detect).toHaveBeenCalledTimes(1);
    fireEvent.click(button("Stop camera"));
    camera.expectStopped();
    fireEvent.click(button("Scan QR"));
    await advance();
    slow.resolve([{ rawValue: URI }]);
    await advance(1200);
    expect(onDecoded).not.toHaveBeenCalled();
    expect(detect).toHaveBeenCalledTimes(4);
    fireEvent.click(button("Stop camera"));
    second.expectStopped();
    await advance(1200);
    expect(detect).toHaveBeenCalledTimes(4);
  });
});
