import { beforeEach, describe, expect, it, vi } from "vitest";
import { sendChat, sideChat, steerChat } from "../../api";
import { call } from "../../transport";
import { printLabContext } from "./api";
import { printLabViewFor, setPrintLabGeometry, setPrintLabModel, setPrintLabResin } from "./contextView";

vi.mock("../../transport", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../transport")>()),
  call: vi.fn(),
}));

describe("Print Lab context", () => {
  beforeEach(() => {
    vi.mocked(call).mockReset();
    vi.mocked(call).mockResolvedValue(undefined);
    setPrintLabModel("");
    setPrintLabResin(null);
  });

  it("reads the context for the requested model and printer", async () => {
    const reply = { print_lab_context: { schema_version: 1, stage: "prepare" } };
    vi.mocked(call).mockResolvedValue(reply);
    await expect(printLabContext({ model: "cube.stl", printer: "K2 Plus" })).resolves.toEqual(reply);
    expect(call).toHaveBeenCalledWith("print_lab_context", {
      request: { model: "cube.stl", printer: "K2 Plus" },
    });
  });

  it("sends the current selection with every kind of Print Lab message", async () => {
    const chat = "shell-printlab-test";
    setPrintLabModel("cube.stl");
    setPrintLabGeometry("cube.stl", {
      size: { x: 20, y: 30, z: 40 },
      fitsBuildVolume: true,
    });
    const first = {
      model: "cube.stl",
      geometry: { size: { x: 20, y: 30, z: 40 }, fitsBuildVolume: true },
    };
    await sendChat(chat, "Does it fit?");
    expect(call).toHaveBeenLastCalledWith("send_chat", expect.objectContaining({ printLabView: first }));

    await sideChat(chat, `${chat}~side-1`, "How tall?", "How tall?", "");
    expect(call).toHaveBeenLastCalledWith("side_chat", expect.objectContaining({ printLabView: first }));

    setPrintLabModel("other.obj");
    await steerChat(chat, "Use this one");
    expect(call).toHaveBeenLastCalledWith("steer_chat", {
      conversationId: chat,
      text: "Use this one",
      printLabView: { model: "other.obj" },
    });

    setPrintLabModel("");
    await sendChat(chat, "Printer status?");
    expect(call).toHaveBeenLastCalledWith(
      "send_chat",
      expect.objectContaining({ printLabView: { model: null } }),
    );
  });

  it("leaves other chats alone and drops closed viewport measurements", async () => {
    setPrintLabModel("cube.stl");
    setPrintLabGeometry("cube.stl", {
      size: { x: 500, y: 30, z: 40 },
      fitsBuildVolume: false,
    });
    await sendChat("shell-other", "Hello");
    expect(vi.mocked(call).mock.calls[0][1]).not.toHaveProperty("printLabView");

    setPrintLabGeometry("cube.stl", null);
    expect(printLabViewFor("shell-printlab-test")).toEqual({ printLabView: { model: "cube.stl" } });
  });

  it("includes resinFile when set and clears it when removed", () => {
    setPrintLabModel("figure.stl");
    setPrintLabResin("resin-123");
    expect(printLabViewFor("shell-printlab-test")).toEqual({
      printLabView: { model: "figure.stl", resinFile: "resin-123" },
    });
    setPrintLabResin(null);
    expect(printLabViewFor("shell-printlab-test")).toEqual({
      printLabView: { model: "figure.stl" },
    });
  });
});
