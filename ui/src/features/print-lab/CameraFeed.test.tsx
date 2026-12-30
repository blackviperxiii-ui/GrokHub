import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { call } from "../../transport";
import { copyImage } from "../clipboard/copyImage";
import { CameraFeed, captureCameraSnapshot, captureVisionSnapshot } from "./CameraFeed";
import { printLabViewFor, setPrintLabModel } from "./contextView";

vi.mock("../../transport", () => ({ call: vi.fn() }));
vi.mock("../clipboard/copyImage", () => ({ copyImage: vi.fn() }));

const THUMB = "data:image/png;base64,iVBORw0KGgo=";
const JPEG = "data:image/jpeg;base64,/9j/2Q==";

class FakeTrack extends EventTarget {
  kind = "video";
  stop = vi.fn();
}

class FakeStream {
  private tracks: FakeTrack[];
  constructor(tracks: FakeTrack[]) {
    this.tracks = tracks;
  }
  getTracks() {
    return this.tracks;
  }
}

class FakePeer {
  static all: FakePeer[] = [];
  connectionState = "new";
  iceConnectionState = "new";
  iceGatheringState = "complete";
  localDescription: { type: string; sdp: string } | null = null;
  remoteDescription: RTCSessionDescriptionInit | null = null;
  ontrack: ((event: { track: FakeTrack; streams: FakeStream[] }) => void) | null = null;
  onconnectionstatechange: (() => void) | null = null;
  oniceconnectionstatechange: (() => void) | null = null;
  track = new FakeTrack();
  addTransceiver = vi.fn(() => ({}));
  getTransceivers = () => [];
  close = vi.fn(() => {
    this.connectionState = "closed";
  });

  constructor() {
    FakePeer.all.push(this);
  }
  async createOffer() {
    return { type: "offer", sdp: "v=0\r\noffer" };
  }
  async setLocalDescription(offer: { type: string; sdp: string }) {
    this.localDescription = offer;
  }
  async setRemoteDescription(answer: RTCSessionDescriptionInit) {
    this.remoteDescription = answer;
  }
  addEventListener() {}
  removeEventListener() {}

  frame() {
    this.silentFrame().dispatchEvent(new Event("loadeddata"));
  }

  /** A decoded frame no media event announces. */
  silentFrame(): HTMLVideoElement {
    const video =
      document.querySelector<HTMLVideoElement>("video.print-lab-camera-capture") ??
      document.querySelector<HTMLVideoElement>("video");
    if (!video) throw new Error("No video waiting for a stream");
    Object.defineProperties(video, {
      readyState: { configurable: true, value: 2 },
      videoWidth: { configurable: true, value: 640 },
      videoHeight: { configurable: true, value: 480 },
    });
    this.ontrack?.({ track: this.track, streams: [new FakeStream([this.track])] });
    return video;
  }
}

function setVisibility(state: DocumentVisibilityState) {
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
  Object.defineProperty(document, "hidden", { configurable: true, get: () => state === "hidden" });
  document.dispatchEvent(new Event("visibilitychange"));
}

function peer(index: number): FakePeer {
  const found = FakePeer.all[index];
  if (!found) throw new Error(`No peer ${index}`);
  return found;
}

let drawImage: ReturnType<typeof vi.fn>;
let toDataURL: ReturnType<typeof vi.fn>;

beforeEach(() => {
  FakePeer.all = [];
  vi.resetAllMocks();
  vi.stubGlobal("RTCPeerConnection", FakePeer);
  vi.spyOn(Math, "random").mockReturnValue(0);
  vi.mocked(copyImage).mockResolvedValue(true);
  vi.mocked(call).mockImplementation(async (command: string) => {
    if (command === "print_lab_camera_offer") return "v=0\r\nanswer";
    if (command === "print_lab_camera_snapshot") return {};
    if (command === "print_lab_camera_save_snapshot") {
      return {
        token: "saved-1",
        name: "K2 Plus-20261229-141530.jpg",
        folder: "print-lab",
        path: "/home/user/.config/nyx-agent/print-lab/K2 Plus-20261229-141530.jpg",
        line: "Saved K2 Plus-20261229-141530.jpg to print-lab",
        revealLabel: "Show in folder",
      };
    }
    if (command === "reveal_saved") return undefined;
    throw new Error(`Unexpected command ${command}`);
  });
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  drawImage = vi.fn();
  toDataURL = vi.fn(() => JPEG);
  const contextMock = function (this: HTMLCanvasElement) {
    return { canvas: this, drawImage } as unknown as CanvasRenderingContext2D;
  };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockImplementation(
    contextMock as unknown as typeof HTMLCanvasElement.prototype.getContext,
  );
  vi.spyOn(HTMLCanvasElement.prototype, "toDataURL").mockImplementation(
    toDataURL as unknown as typeof HTMLCanvasElement.prototype.toDataURL,
  );
});

afterEach(() => {
  setVisibility("visible");
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("CameraFeed", () => {
  it("shows live video, saves one JPEG snapshot, and closes on unmount", async () => {
    const view = render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(peer(0).remoteDescription).toEqual({ type: "answer", sdp: "v=0\r\nanswer" }));
    expect(call).toHaveBeenCalledWith("print_lab_camera_offer", { name: "K2 Plus", offer: "v=0\r\noffer" });
    expect(peer(0).addTransceiver).toHaveBeenCalledWith("video", { direction: "recvonly" });

    act(() => peer(0).frame());
    expect(screen.getByRole("status")).toHaveTextContent("Live");
    expect(screen.getByLabelText("K2 Plus live chamber camera")).toBeVisible();
    expect(screen.queryByAltText("K2 Plus print preview")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));
    expect(await screen.findByAltText("K2 Plus chamber camera snapshot")).toHaveAttribute("src", JPEG);
    expect(drawImage).toHaveBeenCalledTimes(1);
    expect(toDataURL).toHaveBeenCalledTimes(1);
    expect(toDataURL).toHaveBeenCalledWith("image/jpeg", 0.85);
    expect(FakePeer.all).toHaveLength(1);
    expect(peer(0).close).not.toHaveBeenCalled();
    expect(call).toHaveBeenCalledWith("print_lab_camera_snapshot", { name: "K2 Plus", jpeg: "/9j/2Q==" });
    setPrintLabModel("");
    expect(printLabViewFor("shell-printlab-test").printLabView?.printer).toBe("K2 Plus");
    expect(screen.getByRole("status")).toHaveTextContent("Live");
    view.unmount();
    expect(peer(0).close).toHaveBeenCalledTimes(1);
  });

  it("falls back to the job thumbnail and reconnects on request", async () => {
    vi.mocked(call).mockRejectedValueOnce(new Error("Camera offline"));
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent(/Chamber camera/));
    expect(screen.getByAltText("K2 Plus print preview")).toHaveAttribute("src", THUMB);
    expect(peer(0).close).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "Reconnect K2 Plus camera" }));
    await waitFor(() => expect(peer(1).remoteDescription).not.toBeNull());
    act(() => peer(1).frame());
    expect(screen.getByRole("status")).toHaveTextContent("Live");

    act(() => {
      peer(1).connectionState = "failed";
      peer(1).onconnectionstatechange?.();
    });
    expect(screen.getByAltText("K2 Plus print preview")).toHaveAttribute("src", THUMB);
    expect(peer(1).close).toHaveBeenCalledTimes(1);
  });

  it("retries a dropped camera with backoff and recovers without a click", async () => {
    vi.useFakeTimers();
    vi.mocked(call).mockRejectedValueOnce(new Error("Camera offline"));
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole("status")).toHaveTextContent("Chamber camera reconnecting");
    expect(screen.getByAltText("K2 Plus print preview")).toHaveAttribute("src", THUMB);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(4_999);
    });
    expect(FakePeer.all).toHaveLength(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(peer(1).remoteDescription).toEqual({ type: "answer", sdp: "v=0\r\nanswer" });
    act(() => peer(1).frame());
    expect(screen.getByRole("status")).toHaveTextContent("Live");

    act(() => {
      peer(1).connectionState = "failed";
      peer(1).onconnectionstatechange?.();
    });
    expect(screen.getByRole("status")).toHaveTextContent("Chamber camera reconnecting");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(4_999);
    });
    expect(FakePeer.all).toHaveLength(2);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(peer(2).remoteDescription).toEqual({ type: "answer", sdp: "v=0\r\nanswer" });
    act(() => peer(2).frame());
    expect(screen.getByRole("status")).toHaveTextContent("Live");
  });

  it("pauses camera reconnects while the window is hidden", async () => {
    vi.useFakeTimers();
    vi.mocked(call).mockRejectedValue(new Error("Camera offline"));
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole("status")).toHaveTextContent("Chamber camera reconnecting");

    act(() => setVisibility("hidden"));
    expect(screen.getByRole("status")).toHaveTextContent("Camera paused while the window is hidden");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(20_000);
    });
    expect(FakePeer.all).toHaveLength(1);

    vi.mocked(call).mockImplementation(async (command: string) => {
      if (command === "print_lab_camera_offer") return "v=0\r\nanswer";
      throw new Error(`Unexpected command ${command}`);
    });
    act(() => setVisibility("visible"));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(peer(1).remoteDescription).toEqual({ type: "answer", sdp: "v=0\r\nanswer" });
    act(() => peer(1).frame());
    expect(screen.getByRole("status")).toHaveTextContent("Live");
  });

  it("stops automatic reconnects after five retries and resets on a live frame", async () => {
    vi.useFakeTimers();
    vi.mocked(call).mockRejectedValue(new Error("Camera offline"));
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });

    for (const delay of [5_000, 10_000, 20_000, 30_000, 30_000]) {
      const before = FakePeer.all.length;
      await act(async () => {
        await vi.advanceTimersByTimeAsync(delay);
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(FakePeer.all).toHaveLength(before + 1);
    }
    expect(screen.getByRole("status")).toHaveTextContent(
      "Camera unavailable. If it stays down, restart the printer.",
    );
    expect(screen.getAllByRole("status")).toHaveLength(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(FakePeer.all).toHaveLength(6);

    fireEvent.click(screen.getByRole("button", { name: "Reconnect K2 Plus camera" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(FakePeer.all).toHaveLength(7);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5_000);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(FakePeer.all).toHaveLength(8);
  });

  it("takes a snapshot from the live frame without opening another camera session", async () => {
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(peer(0).remoteDescription).not.toBeNull());
    act(() => peer(0).frame());
    expect(screen.getByRole("status")).toHaveTextContent("Live");

    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));
    expect(await screen.findByAltText("K2 Plus chamber camera snapshot")).toHaveAttribute("src", JPEG);
    expect(FakePeer.all).toHaveLength(1);
    expect(peer(0).close).not.toHaveBeenCalled();
    expect(screen.getByRole("status")).toHaveTextContent("Live");
    expect(call).toHaveBeenCalledWith("print_lab_camera_snapshot", { name: "K2 Plus", jpeg: "/9j/2Q==" });
  });

  it("does not retry a camera offer HTTP 400 and names the status", async () => {
    vi.useFakeTimers();
    vi.mocked(call).mockRejectedValue(new Error("The chamber camera answered HTTP 400."));
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole("status")).toHaveTextContent("HTTP 400");
    expect(screen.getByRole("status")).toHaveTextContent("Chamber camera unavailable");
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(FakePeer.all).toHaveLength(1);
  });

  it("keeps reconnect delays at least 3 seconds when jitter is added", async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, "random").mockReturnValue(1);
    vi.mocked(call).mockRejectedValue(new Error("Camera offline"));
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole("status")).toHaveTextContent("Chamber camera reconnecting");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(2_999);
    });
    expect(FakePeer.all).toHaveLength(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(2_001);
    });
    expect(FakePeer.all).toHaveLength(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(1_000);
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(FakePeer.all).toHaveLength(2);
  });

  it("closes the previous camera peer before opening another for the same printer", async () => {
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(peer(0).remoteDescription).not.toBeNull());

    const captured = captureCameraSnapshot("K2 Plus");
    await waitFor(() => expect(FakePeer.all).toHaveLength(2));
    expect(peer(0).close).toHaveBeenCalledTimes(1);
    act(() => peer(1).frame());
    await expect(captured).resolves.toEqual({ dataUrl: JPEG, width: 640, height: 480 });
  });

  it("does not auto-reconnect while the printer is offline, and reconnects when it comes back", async () => {
    vi.useFakeTimers();
    vi.mocked(call).mockRejectedValue(new Error("Camera offline"));
    const view = render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} online enabled />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole("status")).toHaveTextContent("Chamber camera reconnecting");

    view.rerender(<CameraFeed printer="K2 Plus" thumbnail={THUMB} online={false} enabled={false} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(20_000);
    });
    expect(FakePeer.all).toHaveLength(1);
    expect(screen.getByRole("status")).toHaveTextContent("The printer is offline.");

    vi.mocked(call).mockImplementation(async (command: string) => {
      if (command === "print_lab_camera_offer") return "v=0\r\nanswer";
      throw new Error(`Unexpected command ${command}`);
    });
    view.rerender(<CameraFeed printer="K2 Plus" thumbnail={THUMB} online enabled />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(peer(1).remoteDescription).toEqual({ type: "answer", sdp: "v=0\r\nanswer" });
    act(() => peer(1).frame());
    expect(screen.getByRole("status")).toHaveTextContent("Live");
  });

  it("shows the thumbnail when WebRTC is unsupported", async () => {
    vi.stubGlobal("RTCPeerConnection", undefined);
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("doesn't support WebRTC"));
    expect(screen.getByAltText("K2 Plus print preview")).toHaveAttribute("src", THUMB);
    expect(call).not.toHaveBeenCalled();
  });

  it("closes a snapshot connection after a timeout or an encoding error", async () => {
    vi.useFakeTimers();
    const timed = captureCameraSnapshot("K2 Plus");
    const rejected = expect(timed).rejects.toThrow("didn't send a video frame");
    await vi.advanceTimersByTimeAsync(15_000);
    await rejected;
    expect(peer(0).close).toHaveBeenCalledTimes(1);

    toDataURL.mockReturnValue("data:image/png;base64,AAAA");
    const encoding = captureCameraSnapshot("K2 Plus");
    const encodingRejected = expect(encoding).rejects.toThrow("Couldn't encode");
    await vi.advanceTimersByTimeAsync(0);
    peer(1).frame();
    await encodingRejected;
    expect(peer(1).close).toHaveBeenCalledTimes(1);
    expect(document.querySelectorAll("video")).toHaveLength(0);
  });

  it("pauses frame checks while hidden, and looks again on return", async () => {
    vi.useFakeTimers();
    const captured = captureCameraSnapshot("K2 Plus");
    await vi.advanceTimersByTimeAsync(0);
    setVisibility("hidden");
    // Only the 15-second timeout is left.
    expect(vi.getTimerCount()).toBe(1);
    peer(0).silentFrame();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(toDataURL).not.toHaveBeenCalled();

    setVisibility("visible");
    await expect(captured).resolves.toEqual({ dataUrl: JPEG, width: 640, height: 480 });
    expect(vi.getTimerCount()).toBe(0);
    expect(peer(0).close).toHaveBeenCalledTimes(1);
  });

  it("captures while hidden from a media event, or at the timeout without one", async () => {
    vi.useFakeTimers();
    setVisibility("hidden");
    const evented = captureCameraSnapshot("K2 Plus");
    await vi.advanceTimersByTimeAsync(0);
    peer(0).frame();
    await expect(evented).resolves.toEqual({ dataUrl: JPEG, width: 640, height: 480 });

    const silent = captureCameraSnapshot("K2 Plus");
    await vi.advanceTimersByTimeAsync(0);
    peer(1).silentFrame();
    await vi.advanceTimersByTimeAsync(15_000);
    await expect(silent).resolves.toEqual({ dataUrl: JPEG, width: 640, height: 480 });
    expect(vi.getTimerCount()).toBe(0);
  });

  it("closes a pending connection when cancelled before signaling returns", async () => {
    let answer: (value: string) => void = () => {};
    vi.mocked(call).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    );
    const controller = new AbortController();
    const capture = captureCameraSnapshot("K2 Plus", controller.signal);
    const rejected = expect(capture).rejects.toThrow("cancelled");
    await waitFor(() => expect(call).toHaveBeenCalledTimes(1));
    controller.abort();
    await rejected;
    answer("v=0\r\nanswer");
    await Promise.resolve();
    expect(peer(0).close).toHaveBeenCalledTimes(1);
    expect(peer(0).remoteDescription).toBeNull();
  });

  it("announces snapshot capture errors with role='alert'", async () => {
    vi.mocked(call).mockImplementation(async (command: string) => {
      if (command === "print_lab_camera_offer") return "v=0\r\nanswer";
      if (command === "print_lab_camera_snapshot") throw new Error("Printer rejected snapshot");
      throw new Error(`Unexpected command ${command}`);
    });
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(peer(0).remoteDescription).not.toBeNull());
    act(() => peer(0).frame());

    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Couldn't take a snapshot: Printer rejected snapshot");
    expect(FakePeer.all).toHaveLength(1);
  });

  it("saves a snapshot, offers Show in folder, copies it without dialogs, and clears saved state on next snapshot", async () => {
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(peer(0).remoteDescription).not.toBeNull());
    act(() => peer(0).frame());

    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));

    expect(await screen.findByAltText("K2 Plus chamber camera snapshot")).toHaveAttribute("src", JPEG);
    expect(screen.getByRole("button", { name: "Save" })).toBeVisible();
    expect(screen.getByRole("button", { name: "Copy picture" })).toBeVisible();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Show in folder" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(call).toHaveBeenCalledWith("print_lab_camera_save_snapshot", {
      name: "K2 Plus",
      jpeg: "/9j/2Q==",
      clock: expect.objectContaining({
        weekday: expect.any(Number),
        hour: expect.any(Number),
        minute: expect.any(Number),
      }),
    });
    const savedNote = await screen.findByText("Saved K2 Plus-20261229-141530.jpg to print-lab");
    expect(savedNote).toHaveAttribute("role", "status");
    const showBtn = screen.getByRole("button", { name: "Show in folder" });
    fireEvent.click(showBtn);
    await waitFor(() => expect(call).toHaveBeenCalledWith("reveal_saved", { token: "saved-1" }));

    fireEvent.click(screen.getByRole("button", { name: "Copy picture" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(copyImage).toHaveBeenCalledWith(JPEG);
    expect(await screen.findByRole("button", { name: "Copied" })).toBeVisible();

    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Show in folder" })).not.toBeInTheDocument());
    expect(FakePeer.all).toHaveLength(1);
  });

  it("announces Save, Show in folder, and Copy picture errors with role='alert'", async () => {
    vi.mocked(copyImage).mockResolvedValueOnce(false);
    vi.mocked(call).mockImplementation(async (command: string) => {
      if (command === "print_lab_camera_offer") return "v=0\r\nanswer";
      if (command === "print_lab_camera_snapshot") return {};
      if (command === "print_lab_camera_save_snapshot") throw new Error("Disk full");
      if (command === "reveal_saved") throw new Error("File manager missing");
      throw new Error(`Unexpected command ${command}`);
    });
    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(peer(0).remoteDescription).not.toBeNull());
    act(() => peer(0).frame());

    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));

    await screen.findByRole("button", { name: "Save" });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Disk full");

    fireEvent.click(screen.getByRole("button", { name: "Copy picture" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Couldn't copy the picture.");

    vi.mocked(call).mockImplementation(async (command: string) => {
      if (command === "print_lab_camera_offer") return "v=0\r\nanswer";
      if (command === "print_lab_camera_snapshot") return {};
      if (command === "print_lab_camera_save_snapshot") {
        return {
          token: "saved-2",
          name: "K2 Plus-20261229-141531.jpg",
          folder: "print-lab",
          path: "/home/user/.config/nyx-agent/print-lab/K2 Plus-20261229-141531.jpg",
          line: "Saved K2 Plus-20261229-141531.jpg to print-lab",
          revealLabel: "Show in folder",
        };
      }
      if (command === "reveal_saved") throw new Error("File manager missing");
      throw new Error(`Unexpected command ${command}`);
    });

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    const showBtn = await screen.findByRole("button", { name: "Show in folder" });
    fireEvent.click(showBtn);
    expect(await screen.findByRole("alert")).toHaveTextContent("File manager missing");
  });

  it("ignores a stale save resolution after a newer snapshot is captured", async () => {
    const JPEG_2 = "data:image/jpeg;base64,/9j/4AAQ";
    let resolveFirstSave!: (value: {
      token: string;
      name: string;
      folder: string;
      path: string;
      line: string;
      revealLabel: string;
    }) => void;
    let resolveSecondSave!: (value: {
      token: string;
      name: string;
      folder: string;
      path: string;
      line: string;
      revealLabel: string;
    }) => void;
    let saveCalls = 0;

    toDataURL.mockReturnValueOnce(JPEG).mockReturnValueOnce(JPEG_2);
    vi.mocked(call).mockImplementation(async (command: string) => {
      if (command === "print_lab_camera_offer") return "v=0\r\nanswer";
      if (command === "print_lab_camera_snapshot") return {};
      if (command === "print_lab_camera_save_snapshot") {
        saveCalls += 1;
        if (saveCalls === 1) {
          return new Promise((resolve) => {
            resolveFirstSave = resolve;
          });
        }
        return new Promise((resolve) => {
          resolveSecondSave = resolve;
        });
      }
      if (command === "reveal_saved") return undefined;
      throw new Error(`Unexpected command ${command}`);
    });

    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(peer(0).remoteDescription).not.toBeNull());
    act(() => peer(0).frame());

    // Capture snapshot #1 and start saving (kept pending).
    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));
    expect(await screen.findByAltText("K2 Plus chamber camera snapshot")).toHaveAttribute("src", JPEG);

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("button", { name: "Saving…" })).toBeDisabled();

    // Capture snapshot #2 while snapshot #1's save is still pending.
    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));

    await waitFor(() =>
      expect(screen.getByAltText("K2 Plus chamber camera snapshot")).toHaveAttribute("src", JPEG_2),
    );
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "Show in folder" })).not.toBeInTheDocument();

    // Start saving snapshot #2, then settle snapshot #1 first.
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("button", { name: "Saving…" })).toBeDisabled();

    await act(async () => {
      resolveFirstSave({
        token: "saved-old",
        name: "old.jpg",
        folder: "print-lab",
        path: "/home/user/.config/nyx-agent/print-lab/old.jpg",
        line: "Saved old.jpg to print-lab",
        revealLabel: "Show in folder",
      });
      await Promise.resolve();
    });

    expect(screen.queryByText("Saved old.jpg to print-lab")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Show in folder" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Saving…" })).toBeDisabled();

    // Settling snapshot #2 updates the UI with the new token.
    await act(async () => {
      resolveSecondSave({
        token: "saved-new",
        name: "new.jpg",
        folder: "print-lab",
        path: "/home/user/.config/nyx-agent/print-lab/new.jpg",
        line: "Saved new.jpg to print-lab",
        revealLabel: "Show in folder",
      });
      await Promise.resolve();
    });

    expect(await screen.findByText("Saved new.jpg to print-lab")).toHaveAttribute("role", "status");
    fireEvent.click(screen.getByRole("button", { name: "Show in folder" }));
    await waitFor(() => expect(call).toHaveBeenCalledWith("reveal_saved", { token: "saved-new" }));
    expect(call).not.toHaveBeenCalledWith("reveal_saved", { token: "saved-old" });
  });

  it("ignores a stale save rejection after a newer snapshot is captured", async () => {
    const JPEG_2 = "data:image/jpeg;base64,/9j/4AAQ";
    let rejectFirstSave!: (error: Error) => void;

    toDataURL.mockReturnValueOnce(JPEG).mockReturnValueOnce(JPEG_2);
    vi.mocked(call).mockImplementation(async (command: string) => {
      if (command === "print_lab_camera_offer") return "v=0\r\nanswer";
      if (command === "print_lab_camera_snapshot") return {};
      if (command === "print_lab_camera_save_snapshot") {
        return new Promise((_resolve, reject) => {
          rejectFirstSave = reject;
        });
      }
      throw new Error(`Unexpected command ${command}`);
    });

    render(<CameraFeed printer="K2 Plus" thumbnail={THUMB} />);
    await waitFor(() => expect(peer(0).remoteDescription).not.toBeNull());
    act(() => peer(0).frame());

    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));
    expect(await screen.findByAltText("K2 Plus chamber camera snapshot")).toHaveAttribute("src", JPEG);

    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("button", { name: "Saving…" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Take snapshot from K2 Plus" }));
    await waitFor(() =>
      expect(screen.getByAltText("K2 Plus chamber camera snapshot")).toHaveAttribute("src", JPEG_2),
    );

    await act(async () => {
      rejectFirstSave(new Error("Disk full"));
      await Promise.resolve();
    });

    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Save" })).toBeEnabled();
  });
});

describe("vision camera capture", () => {
  it("reads a live frame without opening another camera connection", async () => {
    render(<CameraFeed printer="K2 Plus" thumbnail={null} />);
    await waitFor(() => expect(peer(0).remoteDescription).not.toBeNull());
    act(() => peer(0).frame());

    const captured = await captureVisionSnapshot("K2 Plus", new AbortController().signal);
    expect(captured).toEqual({ dataUrl: JPEG, width: 640, height: 480 });
    expect(FakePeer.all).toHaveLength(1);
    expect(peer(0).close).not.toHaveBeenCalled();
    expect(call).not.toHaveBeenCalledWith("print_lab_camera_snapshot", expect.anything());
  });

  it("releases a connecting live view and restores it after capturing", async () => {
    render(<CameraFeed printer="K2 Plus" thumbnail={null} />);
    await waitFor(() => expect(peer(0).remoteDescription).not.toBeNull());

    const captured = captureVisionSnapshot("K2 Plus", new AbortController().signal);
    await waitFor(() => expect(peer(1).remoteDescription).not.toBeNull());
    expect(peer(0).close).toHaveBeenCalledTimes(1);
    act(() => peer(1).frame());
    await expect(captured).resolves.toEqual({ dataUrl: JPEG, width: 640, height: 480 });
    expect(peer(1).close).toHaveBeenCalledTimes(1);

    await waitFor(() => expect(peer(2).remoteDescription).not.toBeNull());
    act(() => peer(2).frame());
    expect(screen.getByRole("status")).toHaveTextContent("Live");
  });
});
