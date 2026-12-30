import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionMode, Settings, SlashEffect, Staged, StageOutcome } from "./api";

const api = vi.hoisted(() => ({
  sendChat: vi.fn<(id: string, text: string, mode?: SessionMode, attachments?: string[]) => Promise<string>>(),
  stageAttachment: vi.fn<(id: string, name: string, data: string) => Promise<Staged>>(),
  pickAttachments: vi.fn<(id: string) => Promise<StageOutcome[]>>(),
  removeAttachment: vi.fn<(id: string, path: string) => Promise<void>>(),
  runSlash: vi.fn<(line: string, id?: string) => Promise<SlashEffect>>(),
}));

vi.mock("./api", async () => {
  const { chatTabApiStubs } = await import("./chatTabApiStubs");
  return {
  ...chatTabApiStubs(),
  quickChips: () => Promise.resolve([]),
  chipOutcome: () => Promise.resolve(true),
  // No chat saved from an earlier launch.
  getStartChat: () => Promise.resolve(null),
  loadChat: vi.fn(),
  sendChat: api.sendChat,
  stageAttachment: api.stageAttachment,
  pickAttachments: api.pickAttachments,
  removeAttachment: api.removeAttachment,
  runSlash: api.runSlash,
  slashHits: () => Promise.resolve([]),
  getSettings: () =>
    Promise.resolve({
      closeToTray: true,
      hasApiKey: true,
      workspace: "",
      workspacePath: "/home/user",
      approvals: "always",
      desktopControl: false,
      theme: "system",
      version: "3.5.0",
      summonHotkey: false,
      notifications: true,
      dockPanels: false,
      dockLayout: { panes: [{ tabs: ["chat"], active: 0, share: 1000, id: "pane-1" }], focused: 0 },
    } satisfies Settings),
  saveSettings: vi.fn(),
  answerElicit: vi.fn(),
  cancelChat: vi.fn(),
  closeChat: vi.fn(() => Promise.resolve()),
  onChatEvent: () => Promise.resolve(() => {}),
  helperQuestions: () => Promise.resolve([]),
  onEventGap: () => Promise.resolve(() => {}),
};
});

import { REMOTE_TOO_BIG, UNREADABLE_DROP, UNREADABLE_PASTE } from "./AttachChips";
import { Chat } from "./Chat";

function staged(name: string, extra: Partial<Staged> = {}): Staged {
  const image = name.endsWith(".png");
  return {
    path: `/home/user/.config/sessions/shell-x/attach/1-0-${name}`,
    name,
    kind: image ? "image" : "text",
    label: `${image ? "Picture" : "File"} ${name}`,
    status: null,
    ...extra,
  };
}

function paste(files: File[]) {
  fireEvent.paste(screen.getByLabelText("Message"), { clipboardData: { files, types: ["Files"] } });
}

describe("composer attachments", () => {
  beforeEach(() => {
    for (const fn of [api.sendChat, api.stageAttachment, api.pickAttachments, api.removeAttachment, api.runSlash]) {
      fn.mockReset();
    }
    api.removeAttachment.mockResolvedValue();
    api.sendChat.mockResolvedValue("end_turn");
  });

  it("a pasted file becomes a chip, sent as base64 under its name", async () => {
    api.stageAttachment.mockResolvedValue(staged("notes.md"));
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File(["hello"], "notes.md", { type: "text/markdown" })]);

    expect(await screen.findByText("File notes.md")).toBeVisible();
    expect(api.stageAttachment).toHaveBeenCalledTimes(1);
    const [, name, data] = api.stageAttachment.mock.calls[0];
    expect([name, data]).toEqual(["notes.md", "aGVsbG8="]);
  });

  it("× removes the chip and its copy", async () => {
    const notes = staged("notes.md");
    api.stageAttachment.mockResolvedValue(notes);
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File(["hello"], "notes.md")]);
    await screen.findByText("File notes.md");

    await userEvent.click(screen.getByRole("button", { name: "Remove notes.md" }));
    expect(screen.queryByText("File notes.md")).toBeNull();
    expect(api.removeAttachment).toHaveBeenCalledWith(api.stageAttachment.mock.calls[0][0], notes.path);
  });

  it("send takes the chips with the message, then clears them", async () => {
    const shot = staged("shot.png");
    api.stageAttachment.mockResolvedValue(shot);
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File([new Uint8Array([0x89, 0x50])], "shot.png", { type: "image/png" })]);
    await screen.findByText("Picture shot.png");

    await userEvent.type(screen.getByLabelText("Message"), "what is this{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
    const id = api.stageAttachment.mock.calls[0][0];
    expect(api.sendChat).toHaveBeenCalledWith(id, "what is this", undefined, [shot.path]);
    expect(screen.queryByRole("button", { name: "Remove shot.png" })).toBeNull();
    // The message shows what went with it.
    expect(screen.getByText(/what is this\s+Picture shot\.png/)).toHaveAttribute("data-role", "user");
  });

  it("/deep-research takes the chips with the line as typed, then clears them", async () => {
    const paper = staged("paper.md");
    api.stageAttachment.mockResolvedValue(paper);
    api.runSlash.mockResolvedValue({ kind: "turn", text: "/deep-research check its claims" });
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File(["claims"], "paper.md")]);
    await screen.findByText("File paper.md");

    await userEvent.type(screen.getByLabelText("Message"), "/deep-research check its claims{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.stageAttachment.mock.calls[0][0];
    expect(api.sendChat).toHaveBeenCalledWith(id, "/deep-research check its claims", "chat", [paper.path]);
    expect(screen.queryByRole("button", { name: "Remove paper.md" })).toBeNull();
    expect(screen.getByText(/\/deep-research check its claims\s+File paper\.md/)).toHaveAttribute("data-role", "user");
  });

  it.each([
    ["plan", "plan"],
    ["chat", "chat"],
    ["btw", "chat"],
  ] as const)("/%s sends the staged attachment and clears only its chips", async (mode, sentMode) => {
    const paper = staged("paper.md");
    api.stageAttachment.mockResolvedValue(paper);
    api.runSlash.mockResolvedValue({ kind: "mode", mode, text: "review this" });
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File(["claims"], "paper.md")]);
    await screen.findByText("File paper.md");

    await userEvent.type(screen.getByLabelText("Message"), `/${mode} review this{Enter}`);
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    const id = api.stageAttachment.mock.calls[0][0];
    expect(api.sendChat).toHaveBeenCalledWith(id, "review this", sentMode, [paper.path]);
    expect(screen.queryByRole("button", { name: "Remove paper.md" })).toBeNull();
    expect(screen.getByText(/review this\s+File paper\.md/)).toHaveAttribute("data-role", "user");
    expect(api.removeAttachment).not.toHaveBeenCalled();
  });

  it("bare /plan keeps staged attachments for the next message", async () => {
    const paper = staged("paper.md");
    api.stageAttachment.mockResolvedValue(paper);
    api.runSlash.mockResolvedValue({ kind: "mode", mode: "plan", text: null });
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File(["claims"], "paper.md")]);
    await screen.findByText("File paper.md");

    await userEvent.type(screen.getByLabelText("Message"), "/plan{Enter}");
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveValue(""));
    expect(api.sendChat).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Remove paper.md" })).toBeVisible();
    await userEvent.type(screen.getByLabelText("Message"), "review this{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalledTimes(1));
    expect(api.sendChat).toHaveBeenCalledWith(
      api.stageAttachment.mock.calls[0][0],
      "review this",
      "plan",
      [paper.path],
    );
  });

  it("a file alone can be sent", async () => {
    api.stageAttachment.mockResolvedValue(staged("notes.md"));
    render(<Chat onOpenSettings={() => {}} />);
    const send = screen.getByRole("button", { name: "Send" });
    expect(send).toBeDisabled();
    paste([new File(["hello"], "notes.md")]);
    await screen.findByText("File notes.md");
    expect(send).toBeEnabled();
    await userEvent.click(send);
    await waitFor(() =>
      expect(api.sendChat).toHaveBeenCalledWith(expect.any(String), "", undefined, [staged("notes.md").path]),
    );
  });

  it("shows the desktop's refusal in its words", async () => {
    api.stageAttachment.mockRejectedValue("huge.png: file is too large");
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File(["x"], "huge.png", { type: "image/png" })]);
    const refuse = await screen.findByText(/huge\.png: file is too large/);
    expect(refuse).toHaveAttribute("role", "status");
    expect(screen.queryByRole("button", { name: "Remove huge.png" })).toBeNull();
  });

  it("a picture the model can't read shows the note and stops the send", async () => {
    api.stageAttachment.mockResolvedValue(staged("shot.png", { status: "model can't read this file" }));
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File(["x"], "shot.png", { type: "image/png" })]);
    expect(await screen.findByText("model can't read this file")).toBeVisible();
    await userEvent.type(screen.getByLabelText("Message"), "look{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent("shot.png: model can't read this file");
    expect(api.sendChat).not.toHaveBeenCalled();
  });

  it("a 3D model past the picture limit attaches, and one past Print Lab's does not", async () => {
    api.stageAttachment.mockResolvedValue(staged("part.STL", { kind: "model", label: "3D model part.STL" }));
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File([new Uint8Array(8 * 1024 * 1024 + 1)], "part.STL")]);
    expect(await screen.findByText("3D model part.STL")).toBeVisible();
    const huge = new File(["x"], "huge.stl");
    Object.defineProperty(huge, "size", { value: 32 * 1024 * 1024 + 1 });
    paste([huge]);
    expect(await screen.findByText("huge.stl: file is too large")).toBeVisible();
    expect(api.stageAttachment).toHaveBeenCalledTimes(1);
  });

  it("the web app refuses a file over 700 KB before sending it, and has no +", async () => {
    render(<Chat onOpenSettings={() => {}} remote />);
    expect(screen.queryByRole("button", { name: "Attach files" })).toBeNull();
    paste([new File([new Uint8Array(700 * 1024 + 1)], "big.txt")]);
    const bigNote = await screen.findByText(`big.txt ${REMOTE_TOO_BIG}`);
    expect(bigNote).toHaveAttribute("role", "status");
    expect(api.stageAttachment).not.toHaveBeenCalled();
  });

  it("the + opens the picker; a drop on the chat stages its file once", async () => {
    api.pickAttachments.mockResolvedValue([
      { staged: staged("a.txt"), error: null },
      { staged: null, error: "tool.exe: file type is not supported" },
    ]);
    api.stageAttachment.mockResolvedValue(staged("b.txt"));
    render(<Chat onOpenSettings={() => {}} />);
    await userEvent.click(screen.getByRole("button", { name: "Attach files" }));
    expect(await screen.findByText("File a.txt")).toBeVisible();
    expect(screen.getByText(/tool\.exe: file type is not supported/)).toHaveAttribute(
      "role",
      "status",
    );

    const lane = screen.getByLabelText("Message").closest("section");
    if (!lane) throw new Error("no chat lane");
    const dataTransfer = { files: [new File(["b"], "b.txt", { type: "text/plain" })], types: ["Files"] };
    fireEvent.dragOver(lane, { dataTransfer });
    expect(lane).toHaveClass("dropping");
    fireEvent.drop(lane, { dataTransfer });
    expect(await screen.findByText("File b.txt")).toBeVisible();
    expect(lane).not.toHaveClass("dropping");
    expect(api.stageAttachment).toHaveBeenCalledTimes(1);
    expect(api.stageAttachment.mock.calls[0].slice(1)).toEqual(["b.txt", "Yg=="]);
  });

  it("a picture dragged from a web page is let in and staged", async () => {
    api.stageAttachment.mockResolvedValue(staged("pasted.png"));
    render(<Chat onOpenSettings={() => {}} />);
    const lane = screen.getByLabelText("Message").closest("section");
    if (!lane) throw new Error("no chat lane");
    const html = '<img alt="chart" src="data:image/png;base64,iVA=">';
    const dataTransfer = {
      files: [],
      types: ["text/html", "text/uri-list"],
      getData: (t: string) => (t === "text/html" ? html : ""),
    };
    expect(fireEvent.dragOver(lane, { dataTransfer })).toBe(false);
    expect(lane).toHaveClass("dropping");
    expect(fireEvent.drop(lane, { dataTransfer })).toBe(false);
    expect(await screen.findByText("Picture pasted.png")).toBeVisible();
    expect(api.stageAttachment.mock.calls[0].slice(1)).toEqual(["pasted.png", "iVA="]);
  });

  it("a web picture that can't be read says so instead of opening its link", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    const lane = screen.getByLabelText("Message").closest("section");
    if (!lane) throw new Error("no chat lane");
    const dataTransfer = {
      files: [],
      types: ["text/html", "text/uri-list", "text/plain"],
      getData: (t: string) => (t === "text/html" ? '<img src="https://example.com/a.png">' : "https://example.com/a.png"),
    };
    fireEvent.dragOver(lane, { dataTransfer });
    expect(fireEvent.drop(lane, { dataTransfer })).toBe(false);
    expect(await screen.findByText(UNREADABLE_DROP)).toHaveAttribute("role", "status");
    expect(api.stageAttachment).not.toHaveBeenCalled();
  });

  it("a picture only in the clipboard's items is staged, and the box takes no text", async () => {
    api.stageAttachment.mockResolvedValue(staged("pasted.png"));
    render(<Chat onOpenSettings={() => {}} />);
    const shot = new File([new Uint8Array([0x89, 0x50])], "", { type: "image/png" });
    const kept = fireEvent.paste(screen.getByLabelText("Message"), {
      clipboardData: { files: [], items: [{ kind: "file", getAsFile: () => shot }], types: ["Files"] },
    });
    expect(kept).toBe(false);
    expect(await screen.findByText("Picture pasted.png")).toBeVisible();
    expect(api.stageAttachment.mock.calls[0].slice(1)).toEqual(["pasted.png", "iVA="]);
  });

  it("a picture copied from a page comes from its html", async () => {
    api.stageAttachment.mockResolvedValue(staged("pasted.png"));
    render(<Chat onOpenSettings={() => {}} />);
    const html = '<p><img alt="chart" src="data:image/png;base64,iVA="></p>';
    fireEvent.paste(screen.getByLabelText("Message"), {
      clipboardData: { files: [], types: ["text/html"], getData: (t: string) => (t === "text/html" ? html : "") },
    });
    expect(await screen.findByText("Picture pasted.png")).toBeVisible();
    expect(api.stageAttachment.mock.calls[0].slice(1)).toEqual(["pasted.png", "iVA="]);
  });

  it("a text paste is never stopped, and text with a picture keeps both", async () => {
    api.stageAttachment.mockResolvedValue(staged("shot.png"));
    render(<Chat onOpenSettings={() => {}} />);
    const box = screen.getByLabelText("Message");
    const text = { files: [], types: ["text/plain"], getData: () => "hello there" };
    expect(fireEvent.paste(box, { clipboardData: text })).toBe(true);
    expect(api.stageAttachment).not.toHaveBeenCalled();

    const both = {
      files: [new File([new Uint8Array([0x89, 0x50])], "shot.png", { type: "image/png" })],
      types: ["Files", "text/plain"],
      getData: (t: string) => (t === "text/plain" ? "see the chart" : ""),
    };
    expect(fireEvent.paste(box, { clipboardData: both })).toBe(true);
    expect(await screen.findByText("Picture shot.png")).toBeVisible();
  });

  it("a picture the clipboard can't hand over says so", async () => {
    render(<Chat onOpenSettings={() => {}} />);
    fireEvent.paste(screen.getByLabelText("Message"), {
      clipboardData: { files: [], items: [], types: ["image/png"], getData: () => "" },
    });
    expect(await screen.findByText(UNREADABLE_PASTE)).toHaveAttribute("role", "status");
    expect(api.stageAttachment).not.toHaveBeenCalled();
  });

  it("a picture's chip shows its small copy and size, and the sent message keeps it", async () => {
    const thumb = "data:image/png;base64,iVBORw0KGgo=";
    api.stageAttachment.mockResolvedValue(staged("shot.png", { bytes: 2048, thumb }));
    render(<Chat onOpenSettings={() => {}} />);
    paste([new File([new Uint8Array([0x89, 0x50])], "shot.png", { type: "image/png" })]);
    const chip = (await screen.findByText("Picture shot.png")).closest(".chip");
    expect(chip).toHaveAttribute("title", "shot.png, 2 KB");
    expect(chip?.querySelector("img")).toHaveAttribute("src", thumb);

    await userEvent.type(screen.getByLabelText("Message"), "what is this{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
    const sentImg = screen.getByRole("img", { name: "Picture shot.png" });
    expect(sentImg).toHaveClass("sent-picture");
    expect(sentImg).toHaveAttribute("src", thumb);
    expect(sentImg).toHaveAttribute("alt", "Picture shot.png");
  });

  it("sent pictures without labels fall back to numbered alt text", async () => {
    const thumb1 = "data:image/png;base64,AAAA";
    const thumb2 = "data:image/png;base64,BBBB";
    api.stageAttachment
      .mockResolvedValueOnce(staged("one.png", { label: "", thumb: thumb1 }))
      .mockResolvedValueOnce(staged("two.png", { label: "", thumb: thumb2 }));
    render(<Chat onOpenSettings={() => {}} />);
    paste([
      new File([new Uint8Array([0x89, 0x50])], "one.png", { type: "image/png" }),
      new File([new Uint8Array([0x89, 0x50])], "two.png", { type: "image/png" }),
    ]);
    await waitFor(() => expect(api.stageAttachment).toHaveBeenCalledTimes(2));

    await userEvent.type(screen.getByLabelText("Message"), "compare these{Enter}");
    await waitFor(() => expect(api.sendChat).toHaveBeenCalled());
    expect(screen.getByRole("img", { name: "Picture 1 you sent" })).toHaveAttribute("src", thumb1);
    expect(screen.getByRole("img", { name: "Picture 2 you sent" })).toHaveAttribute("src", thumb2);
  });

  it("an eleventh file is refused without asking the desktop", async () => {
    let n = 0;
    api.stageAttachment.mockImplementation(() => Promise.resolve(staged(`f${n++}.txt`)));
    render(<Chat onOpenSettings={() => {}} />);
    paste(Array.from({ length: 11 }, (_, i) => new File(["x"], `f${i}.txt`)));
    const capNote = await screen.findByText(/f10\.txt: too many attachments/);
    expect(capNote).toHaveAttribute("role", "status");
    expect(api.stageAttachment).toHaveBeenCalledTimes(10);
    expect(screen.getByRole("button", { name: "too many attachments" })).toBeDisabled();
  });
});
