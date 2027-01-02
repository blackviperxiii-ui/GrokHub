import { Activity } from "react";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HF_NOTE, ModelLibrary, hfNoHits } from "./ModelLibrary";
import type { LibraryStatus, LibraryView } from "./api";

const api = vi.hoisted(() => ({
  getModelLibrary: vi.fn<() => Promise<LibraryView>>(),
  downloadModels: vi.fn<(ids: string[]) => Promise<LibraryView>>(),
  cancelModelDownloads: vi.fn<() => Promise<void>>(),
  removeLibraryModel: vi.fn<(id: string) => Promise<LibraryView>>(),
  setLocalCoding: vi.fn<(on: boolean) => Promise<LibraryView>>(),
  removeRetiredModel: vi.fn<(file: string) => Promise<LibraryView>>(),
  searchHfGguf: vi.fn(),
  listHfGgufFiles: vi.fn(),
  downloadHfGguf: vi.fn(),
  onHfDownloadEvent: vi.fn(async (cb: (line: string) => void) => {
    hfEvents.push(cb);
    return () => undefined;
  }),
  onModelLibraryEvent: vi.fn(async (cb: (s: LibraryStatus) => void) => {
    events.push(cb);
    return () => undefined;
  }),
}));
const events = vi.hoisted(() => [] as ((s: LibraryStatus) => void)[]);
const hfEvents = vi.hoisted(() => [] as ((line: string) => void)[]);
vi.mock("./api", () => api);

const idle: LibraryStatus = { job: null, queued: 0, message: null, errors: {}, running: false };

function library(over: Partial<LibraryView> = {}): LibraryView {
  return {
    tabs: [
      {
        label: "Chat",
        rows: [
          {
            id: "g12",
            name: "Gemma 4 E4B",
            line: "Gemma 4 E4B · 6.9 GB · Fits this PC · General chat · Uncensored · Gemma",
            useCase: "General chat",
            about: "Longer tasks and stronger answers.",
            state: "download",
          },
          {
            id: "e2b",
            name: "Gemma 4 E2B",
            line: "Gemma 4 E2B · 3.2 GB · Fits this PC · General chat · Uncensored · Gemma",
            useCase: "General chat",
            about: "Quick chats and background tasks, even on a laptop.",
            state: "inUse",
          },
        ],
        empty: null,
        all: { ids: ["g12", "g12-mtp"], line: "2 models, 8.4 GB in all." },
      },
      {
        label: "Drafts",
        rows: [
          {
            id: "e2b-mtp",
            name: "Gemma 4 E2B draft model",
            line: "Gemma 4 E2B draft model · 0.4 GB · Fits this PC · General chat · Uncensored · Gemma",
            useCase: "General chat",
            about: "Makes Gemma 4 E2B reply faster.",
            state: "downloaded",
          },
        ],
        empty: null,
        all: null,
      },
      { label: "Image", rows: [], empty: "No image models yet. They arrive with on-device image making.", all: null },
      { label: "Voice", rows: [], empty: "No voice models yet. They arrive with on-device voice.", all: null },
      { label: "Other", rows: [], empty: "Nothing here yet.", all: null },
    ],
    lineup: {
      ids: ["g12", "g12-mtp", "zimg"],
      line: "Downloads 3 models (Gemma 4 E4B, Gemma 4 E4B draft model, Z-Image Turbo), 14.6 GB in all. Speed: Gemma 4 E2B (downloaded) · Everyday: Gemma 4 E4B · Video: Wan 2.2 5B video",
      roles: [
        "Speed: Gemma 4 E2B (downloaded)",
        "Everyday: Gemma 4 E4B",
        "Video: Wan 2.2 5B video",
      ],
      reason: "Picked Gemma 4 E4B for NVIDIA GeForce RTX 4070 (12 GB VRAM).",
    },
    everything: { ids: ["g12", "g12-mtp"], line: "2 models, 8.4 GB in all." },
    status: idle,
    retired: [],
    notices: [],
    ...over,
  };
}

describe("ModelLibrary", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.onModelLibraryEvent.mockImplementation(async (cb) => {
      events.push(cb);
      return () => undefined;
    });
    events.length = 0;
  });

  it("offers everything that fits once the lineup is downloaded", async () => {
    api.getModelLibrary.mockResolvedValue(
      library({
        lineup: {
          ids: [],
          line: "This PC has its best lineup. Everyday: Gemma 4 E4B (downloaded).",
          roles: ["Everyday: Gemma 4 E4B (downloaded)"],
        },
        everything: {
          ids: ["g12", "g12-mtp"],
          line: "2 models, 8.4 GB in all.",
          freeDisk: "120 GB free on the install drive",
        },
        status: { ...idle, message: "Downloaded Z-Image Turbo pictures." },
      }),
    );
    render(<ModelLibrary />);
    const panel = await screen.findByRole("region", { name: "Best lineup for this PC" });
    expect(within(panel).getByText("This PC has its best lineup.")).toBeInTheDocument();
    expect(within(panel).getByText("Everyday: Gemma 4 E4B (downloaded)")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Download lineup" })).toBeNull();
    expect(within(panel).getByRole("button", { name: "Lineup up to date" })).toBeDisabled();
    const next = within(panel).getByLabelText("Next after lineup");
    expect(within(next).getByText("120 GB free on the install drive")).toBeInTheDocument();
    expect(within(next).getByText("Downloaded Z-Image Turbo pictures.")).toBeInTheDocument();
    await userEvent.click(
      within(next).getByRole("button", {
        name: "Download everything that fits (2 models, 8.4 GB in all.)",
      }),
    );
    expect(api.downloadModels).toHaveBeenCalledWith(["g12", "g12-mtp"]);
  });

  it("disables everything that fits when free disk won't cover it", async () => {
    api.getModelLibrary.mockResolvedValue(
      library({
        lineup: {
          ids: [],
          line: "This PC has its best lineup. Everyday: Gemma 4 E4B (downloaded).",
          roles: ["Everyday: Gemma 4 E4B (downloaded)"],
        },
        everything: {
          ids: [],
          line: "2 models, 8.4 GB in all.",
          freeDisk: "1.0 GB free on the install drive",
          blocked: "Needs 7.4 GB more free disk for everything that fits.",
        },
      }),
    );
    render(<ModelLibrary />);
    const panel = await screen.findByRole("region", { name: "Best lineup for this PC" });
    const next = within(panel).getByLabelText("Next after lineup");
    expect(
      within(next).getByRole("button", {
        name: "Download everything that fits (2 models, 8.4 GB in all.)",
      }),
    ).toBeDisabled();
    expect(within(next).getByText("Needs 7.4 GB more free disk for everything that fits.")).toBeInTheDocument();
    expect(within(next).getByText("1.0 GB free on the install drive")).toBeInTheDocument();
  });

  it("lists a download from an older catalog and confirms before removing it", async () => {
    const old = { file: "granite-4.2-8b-heretic-Q4_K_M.gguf", replacedBy: "IBM Granite 4.2 8B", mb: 4870 };
    api.getModelLibrary.mockResolvedValue(library({ retired: [old] }));
    api.removeRetiredModel.mockResolvedValue(library());
    render(<ModelLibrary />);
    const section = await screen.findByRole("region", { name: "Older downloads" });
    expect(section).toHaveTextContent("granite-4.2-8b-heretic-Q4_K_M.gguf (4.8 GB, was IBM Granite 4.2 8B)");
    await userEvent.click(within(section).getByRole("button", { name: `Remove ${old.file}` }));
    expect(api.removeRetiredModel).not.toHaveBeenCalled();
    const confirm = within(section).getByRole("group", { name: `Remove ${old.file}? 4.8 GB.` });
    await userEvent.click(within(confirm).getByRole("button", { name: "Remove" }));
    expect(api.removeRetiredModel).toHaveBeenCalledTimes(1);
    expect(api.removeRetiredModel).toHaveBeenCalledWith(old.file);
    expect(screen.queryByRole("region", { name: "Older downloads" })).toBeNull();
  });

  it("tells what an update replaced or removed, with nothing to approve", async () => {
    api.getModelLibrary.mockResolvedValue(
      library({
        notices: [
          "Updated Gemma 4 E2B to Gemma 4 E2B Q5 and removed the old files.",
          "Removed Old Model: it is no longer in the catalog and nothing was using it.",
        ],
      }),
    );
    render(<ModelLibrary />);
    const section = await screen.findByRole("region", { name: "Recent model changes" });
    expect(within(section).getAllByRole("listitem").map((li) => li.textContent)).toEqual([
      "Updated Gemma 4 E2B to Gemma 4 E2B Q5 and removed the old files.",
      "Removed Old Model: it is no longer in the catalog and nothing was using it.",
    ]);
    expect(within(section).queryByRole("button")).toBeNull();
  });

  it("renders when the payload leaves notices out", async () => {
    const { notices: _notices, ...older } = library();
    api.getModelLibrary.mockResolvedValue(older as unknown as LibraryView);
    render(<ModelLibrary />);
    expect(await screen.findByRole("button", { name: "Download lineup" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Recent model changes" })).toBeNull();
  });

  it("shows no change list when nothing was replaced", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    render(<ModelLibrary />);
    await screen.findByRole("tablist", { name: "Model kinds" });
    expect(screen.queryByRole("region", { name: "Recent model changes" })).toBeNull();
  });

  it("labels the optional CAD assistant and keeps it individually downloadable", async () => {
    const view = library();
    view.tabs[0].rows.push({
      id: "qwen3.5-9b-cad-q4_k_m",
      name: "Qwen3.5 9B CAD",
      line: "Qwen3.5 9B CAD · 5.4 GB · Fits this PC · 3D & CAD · Apache-2.0",
      useCase: "3D & CAD",
      about: "Optional CAD planning and visual reasoning assistant. Download its matching vision projector from Other to use images; it does not generate meshes directly.",
      state: "download",
    });
    api.getModelLibrary.mockResolvedValue(view);
    api.downloadModels.mockResolvedValue(view);
    render(<ModelLibrary />);
    const row = await screen.findByRole("listitem", { name: "Qwen3.5 9B CAD" });
    expect(row).toHaveTextContent("3D & CAD");
    expect(row).toHaveTextContent("does not generate meshes directly");
    await userEvent.click(within(row).getByRole("button", { name: "Download Qwen3.5 9B CAD" }));
    expect(api.downloadModels).toHaveBeenCalledWith(["qwen3.5-9b-cad-q4_k_m"]);
  });

  it("shows the tabs and the rows, with In use and Download", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    render(<ModelLibrary />);
    const tabs = await screen.findByRole("tablist", { name: "Model kinds" });
    expect(within(tabs).getAllByRole("tab").map((t) => t.textContent)).toEqual([
      "Chat (2)",
      "Drafts (1)",
      "Image (0)",
      "Voice (0)",
      "Other (0)",
    ]);
    const inUse = screen.getByRole("listitem", { name: "Gemma 4 E2B" });
    expect(inUse).toHaveTextContent("General chat");
    expect(inUse).toHaveTextContent("In use.");
    await userEvent.click(screen.getByRole("tab", { name: "Image (0)" }));
    expect(screen.getByText(/No image models yet/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("tab", { name: "Drafts (1)" }));
    api.removeLibraryModel.mockResolvedValue(library());
    await userEvent.click(screen.getByRole("button", { name: "Remove Gemma 4 E2B draft model" }));
    expect(api.removeLibraryModel).not.toHaveBeenCalled();
    const confirm = screen.getByRole("group", {
      name: "Remove Gemma 4 E2B draft model? 0.4 GB. You can download it again.",
    });
    await userEvent.click(within(confirm).getByRole("button", { name: "Keep" }));
    expect(api.removeLibraryModel).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Remove Gemma 4 E2B draft model" }));
    await userEvent.click(
      within(
        screen.getByRole("group", {
          name: "Remove Gemma 4 E2B draft model? 0.4 GB. You can download it again.",
        }),
      ).getByRole("button", { name: "Remove" }),
    );
    expect(api.removeLibraryModel).toHaveBeenCalledTimes(1);
    expect(api.removeLibraryModel).toHaveBeenCalledWith("e2b-mtp");
  });

  it("puts the best lineup panel above the tabs with one role per line", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    render(<ModelLibrary />);
    const panel = await screen.findByRole("region", { name: "Best lineup for this PC" });
    const tabs = screen.getByRole("tablist", { name: "Model kinds" });
    expect(panel.compareDocumentPosition(tabs) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(
      within(panel).getByText(
        "Downloads 3 models (Gemma 4 E4B, Gemma 4 E4B draft model, Z-Image Turbo), 14.6 GB in all.",
      ),
    ).toBeInTheDocument();
    expect(
      within(panel).getByText("Picked Gemma 4 E4B for NVIDIA GeForce RTX 4070 (12 GB VRAM)."),
    ).toBeInTheDocument();
    expect(within(panel).getByRole("list", { name: "Lineup roles" }).textContent).toBe(
      "Speed: Gemma 4 E2B (downloaded)Everyday: Gemma 4 E4BVideo: Wan 2.2 5B video",
    );
    expect(within(panel).getByText("Speed: Gemma 4 E2B (downloaded)").className).toContain(
      "lineup-role-downloaded",
    );
    expect(within(panel).getByText("Everyday: Gemma 4 E4B").className).toContain("lineup-role-needed");
    expect(screen.queryByText(/\.\./)).toBeNull();
  });

  const coder = {
    id: "coder",
    name: "Qwen2.5-Coder 7B",
    line: "Qwen2.5-Coder 7B · 4.7 GB · Fast · Coding",
    useCase: "Coding",
    about: "Writes code.",
    bucket: "fast",
    state: "download",
  } as const;
  const slot = { on: false, row: coder, size: "4.7 GB", note: null };

  it("adds the coding slot with one click, and downloads and removes with one more", async () => {
    api.getModelLibrary.mockResolvedValue(library({ coding: slot }));
    api.setLocalCoding.mockResolvedValue(library({ coding: { ...slot, on: true } }));
    api.downloadModels.mockResolvedValue(
      library({ coding: { ...slot, on: true, row: { ...coder, state: "downloaded" } } }),
    );
    api.removeLibraryModel.mockResolvedValue(library({ coding: { ...slot, on: true } }));
    render(<ModelLibrary />);
    const toggle = await screen.findByRole("switch", {
      name: "Include a dedicated local coding model",
    });
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByText("Coding: Qwen2.5-Coder 7B")).toBeNull();

    await userEvent.click(toggle);
    expect(api.setLocalCoding).toHaveBeenCalledWith(true);
    expect(screen.queryByRole("dialog")).toBeNull();
    const row = within(screen.getByRole("list", { name: "Lineup roles" }))
      .getByText("Coding: Qwen2.5-Coder 7B")
      .closest("li")!;
    expect(within(row).getByText("4.7 GB")).toBeInTheDocument();
    expect(within(row).getByText("Fast")).toBeInTheDocument();
    expect(api.downloadModels).not.toHaveBeenCalled();

    await userEvent.click(
      screen.getByRole("button", { name: "Download Qwen2.5-Coder 7B for the coding slot" }),
    );
    expect(api.downloadModels).toHaveBeenCalledWith(["coder"]);
    await userEvent.click(
      screen.getByRole("button", { name: "Remove Qwen2.5-Coder 7B from the coding slot" }),
    );
    expect(api.removeLibraryModel).toHaveBeenCalledWith("coder");
  });

  it("says when no coding model runs well here, and why the switch failed", async () => {
    api.getModelLibrary.mockResolvedValue(
      library({
        coding: { on: true, row: null, size: null, note: "No coding model runs well on this PC." },
      }),
    );
    api.setLocalCoding.mockRejectedValue(new Error("Could not save the setting."));
    render(<ModelLibrary />);
    expect(await screen.findByText("No coding model runs well on this PC.")).toBeInTheDocument();
    const toggle = screen.getByRole("switch");
    await userEvent.click(toggle);
    expect(await screen.findByText("Could not save the setting.")).toBeInTheDocument();
    expect(toggle).toHaveAttribute("aria-checked", "true");
  });

  it("downloads the lineup it described and shows progress until the queue ends", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    const busy: LibraryStatus = {
      job: { id: "g12", line: "Downloading Gemma 4 E4B: 1.0 of 6.9 GB", pct: 14 },
      queued: 1,
      message: null,
      errors: {},
      running: true,
    };
    api.downloadModels.mockResolvedValue(library({ status: busy }));
    render(<ModelLibrary />);
    const panel = await screen.findByRole("region", { name: "Best lineup for this PC" });
    expect(
      within(panel).getByText(
        "Downloads 3 models (Gemma 4 E4B, Gemma 4 E4B draft model, Z-Image Turbo), 14.6 GB in all.",
      ),
    ).toBeInTheDocument();
    expect(within(panel).getByText("Speed: Gemma 4 E2B (downloaded)")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Download everything/ })).toBeNull();
    await userEvent.click(within(panel).getByRole("button", { name: "Download lineup" }));
    expect(api.downloadModels).toHaveBeenCalledWith(["g12", "g12-mtp", "zimg"]);
    // In-place Cancel, progress, and queue count on the lineup card.
    expect(
      await within(panel).findByText("Downloading Gemma 4 E4B: 1.0 of 6.9 GB (14%)"),
    ).toBeInTheDocument();
    expect(within(panel).getByRole("button", { name: "Cancel" })).toBeInTheDocument();
    expect(within(panel).getByText("1 more after this one.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Download queue")).toBeNull();
    expect(screen.queryByRole("button", { name: "Cancel downloads" })).toBeNull();
    await userEvent.click(within(panel).getByRole("button", { name: "Cancel" }));
    expect(api.cancelModelDownloads).toHaveBeenCalled();
    api.getModelLibrary.mockResolvedValue(library({ status: { ...idle, message: "Downloaded Gemma 4 E4B." } }));
    act(() => {
      for (const cb of events) cb({ ...idle, message: "Downloaded Gemma 4 E4B." });
    });
    expect(await screen.findByText("Downloaded Gemma 4 E4B.")).toBeInTheDocument();
    expect(api.getModelLibrary).toHaveBeenCalledTimes(2);
  });

  it("flips Download lineup to Cancel with progress on click", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    let resolveDownload: (v: LibraryView) => void = () => undefined;
    api.downloadModels.mockImplementation(
      () =>
        new Promise<LibraryView>((resolve) => {
          resolveDownload = resolve;
        }),
    );
    render(<ModelLibrary />);
    const panel = await screen.findByRole("region", { name: "Best lineup for this PC" });
    await userEvent.click(within(panel).getByRole("button", { name: "Download lineup" }));
    expect(within(panel).getByText("Starting lineup download… (0%)")).toBeInTheDocument();
    expect(within(panel).getByRole("button", { name: "Cancel" })).toBeInTheDocument();
    expect(within(panel).queryByRole("button", { name: "Download lineup" })).toBeNull();
    resolveDownload(
      library({
        status: {
          job: { id: "g12", line: "Downloading Gemma 4 E4B: 2.6 of 6.2 GB", pct: 42 },
          queued: 0,
          message: null,
          errors: {},
          running: true,
        },
      }),
    );
    expect(
      await within(panel).findByText("Downloading Gemma 4 E4B: 2.6 of 6.2 GB (42%)"),
    ).toBeInTheDocument();
  });

  it("Cancel on the lineup card also stops the download", async () => {
    api.getModelLibrary.mockResolvedValue(
      library({
        status: {
          job: { id: "g12", line: "Downloading Gemma 4 E4B: 1.0 of 6.9 GB", pct: 14 },
          queued: 0,
          message: null,
          errors: {},
          running: true,
        },
      }),
    );
    render(<ModelLibrary />);
    const panel = await screen.findByRole("region", { name: "Best lineup for this PC" });
    expect(within(panel).getByText("Last one in the queue.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Download queue")).toBeNull();
    await userEvent.click(within(panel).getByRole("button", { name: "Cancel" }));
    expect(api.cancelModelDownloads).toHaveBeenCalled();
  });

  it("shows size before download, live bytes and 50%, and Cancel cleans up the partial", async () => {
    const before = library({
      tabs: [
        {
          label: "Chat",
          rows: [
            {
              id: "big",
              name: "Demo 4.2 GB",
              line: "Demo 4.2 GB · 4.2 GB · Fits this PC · General chat · MIT",
              useCase: "General chat",
              about: "A catalog model used to prove size and progress.",
              state: "download",
            },
          ],
          empty: null,
          all: null,
        },
      ],
      lineup: null,
      everything: null,
    });
    api.getModelLibrary.mockResolvedValue(before);
    render(<ModelLibrary />);
    const row = await screen.findByRole("listitem", { name: "Demo 4.2 GB" });
    expect(within(row).getByText(/· 4\.2 GB ·/)).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("button", { name: /I understand|Approve|Confirm/i })).toBeNull();

    const mid: LibraryStatus = {
      job: { id: "big", line: "Downloading Demo 4.2 GB: 2.1 of 4.2 GB", pct: 50 },
      queued: 0,
      message: null,
      errors: {},
      running: true,
    };
    const downloading = library({
      ...before,
      tabs: [
        {
          ...before.tabs[0],
          rows: [{ ...before.tabs[0].rows[0], state: "downloading" }],
        },
      ],
      status: mid,
    });
    api.downloadModels.mockResolvedValue(downloading);
    await userEvent.click(within(row).getByRole("button", { name: "Download Demo 4.2 GB" }));

    expect(await within(row).findByText("Downloading Demo 4.2 GB: 2.1 of 4.2 GB (50%)")).toBeInTheDocument();
    expect(within(row).getByRole("progressbar", { name: "Demo 4.2 GB download progress" })).toHaveAttribute(
      "aria-valuenow",
      "50",
    );
    expect(within(row).getByText("Last one in the queue.")).toBeInTheDocument();
    expect(screen.queryByLabelText("Download queue")).toBeNull();
    api.cancelModelDownloads.mockResolvedValue(undefined);
    await userEvent.click(within(row).getByRole("button", { name: "Cancel" }));
    expect(api.cancelModelDownloads).toHaveBeenCalledTimes(1);
  });
  it("keeps one progress bar and Cancel when a row download runs beside the lineup card", async () => {
    const before = library();
    api.getModelLibrary.mockResolvedValue(before);
    const mid: LibraryStatus = {
      job: { id: "g12", line: "Downloading Gemma 4 E4B: 1.0 of 6.9 GB", pct: 14 },
      queued: 0,
      message: null,
      errors: {},
      running: true,
    };
    api.downloadModels.mockResolvedValue(
      library({
        tabs: [
          {
            ...before.tabs[0],
            rows: before.tabs[0].rows.map((row) =>
              row.id === "g12" ? { ...row, state: "downloading" } : row,
            ),
          },
          ...before.tabs.slice(1),
        ],
        status: mid,
      }),
    );
    render(<ModelLibrary />);
    const panel = await screen.findByRole("region", { name: "Best lineup for this PC" });
    const row = await screen.findByRole("listitem", { name: "Gemma 4 E4B" });
    await userEvent.click(within(row).getByRole("button", { name: "Download Gemma 4 E4B" }));
    expect(
      await within(row).findByRole("progressbar", { name: "Gemma 4 E4B download progress" }),
    ).toBeInTheDocument();
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: "Cancel" })).toHaveLength(1);
    expect(within(panel).getByRole("button", { name: "Download lineup" })).toBeInTheDocument();
    expect(within(panel).queryByRole("progressbar")).toBeNull();
    expect(within(panel).queryByRole("button", { name: "Cancel" })).toBeNull();
  });
  it("shows one progress bar, on the row, when the lineup's active model is on the open tab", async () => {
    const before = library();
    api.getModelLibrary.mockResolvedValue(before);
    const busy: LibraryStatus = {
      job: { id: "g12", line: "Downloading Gemma 4 E4B: 1.0 of 6.9 GB", pct: 14 },
      queued: 2,
      message: null,
      errors: {},
      running: true,
    };
    api.downloadModels.mockResolvedValue(
      library({
        tabs: [
          {
            ...before.tabs[0],
            rows: before.tabs[0].rows.map((row) =>
              row.id === "g12" ? { ...row, state: "downloading" } : row,
            ),
          },
          ...before.tabs.slice(1),
        ],
        status: busy,
      }),
    );
    render(<ModelLibrary />);
    const panel = await screen.findByRole("region", { name: "Best lineup for this PC" });
    await userEvent.click(within(panel).getByRole("button", { name: "Download lineup" }));
    const row = screen.getByRole("listitem", { name: "Gemma 4 E4B" });
    expect(
      await within(row).findByRole("progressbar", { name: "Gemma 4 E4B download progress" }),
    ).toBeInTheDocument();
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: "Cancel" })).toHaveLength(1);
    expect(screen.getAllByText("2 more after this one.")).toHaveLength(1);
    expect(within(panel).queryByRole("progressbar")).toBeNull();
    expect(within(panel).getByRole("button", { name: "Downloading lineup…" })).toBeDisabled();
    expect(within(panel).queryByRole("button", { name: "Download lineup" })).toBeNull();
  });

  it("keeps progress and Cancel on the page when the active row is on another tab and there is no lineup", async () => {
    const base = library();
    api.getModelLibrary.mockResolvedValue(
      library({
        lineup: null,
        tabs: [
          base.tabs[0],
          {
            ...base.tabs[1],
            rows: [{ ...base.tabs[1].rows[0], state: "downloading" }],
          },
          ...base.tabs.slice(2),
        ],
        status: {
          job: { id: "e2b-mtp", line: "Downloading Gemma 4 E2B draft model: 0.1 of 0.4 GB", pct: 25 },
          queued: 0,
          message: null,
          errors: {},
          running: true,
        },
      }),
    );
    api.cancelModelDownloads.mockResolvedValue(undefined);
    render(<ModelLibrary />);
    const queue = await screen.findByRole("region", { name: "Download queue" });
    expect(within(queue).getByRole("progressbar", { name: "Download progress" })).toHaveAttribute(
      "aria-valuenow",
      "25",
    );
    expect(within(queue).getByText("Last one in the queue.")).toBeInTheDocument();
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    await userEvent.click(within(queue).getByRole("button", { name: "Cancel" }));
    expect(api.cancelModelDownloads).toHaveBeenCalledTimes(1);

    // Opening the row's tab moves the one bar onto the row.
    await userEvent.click(screen.getByRole("tab", { name: "Drafts (1)" }));
    const row = screen.getByRole("listitem", { name: "Gemma 4 E2B draft model" });
    expect(
      within(row).getByRole("progressbar", { name: "Gemma 4 E2B draft model download progress" }),
    ).toBeInTheDocument();
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    expect(screen.queryByRole("region", { name: "Download queue" })).toBeNull();
  });

  it("shows no bar on a downloading row that isn't the active job", async () => {
    const base = library();
    api.getModelLibrary.mockResolvedValue(
      library({
        lineup: null,
        tabs: [
          {
            ...base.tabs[0],
            rows: base.tabs[0].rows.map((row) =>
              row.id === "g12" ? { ...row, state: "downloading" } : row,
            ),
          },
          ...base.tabs.slice(1),
        ],
        status: {
          job: { id: "hf-qwen3", line: "Downloading Qwen3-8B-Q4_K_M.gguf: 1.0 of 4.7 GB", pct: 21 },
          queued: 0,
          message: null,
          errors: {},
          running: true,
        },
      }),
    );
    render(<ModelLibrary />);
    const queue = await screen.findByRole("region", { name: "Download queue" });
    expect(
      within(queue).getByText("Downloading Qwen3-8B-Q4_K_M.gguf: 1.0 of 4.7 GB (21%)"),
    ).toBeInTheDocument();
    const row = screen.getByRole("listitem", { name: "Gemma 4 E4B" });
    expect(within(row).queryByRole("progressbar")).toBeNull();
    expect(screen.getAllByRole("progressbar")).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: "Cancel" })).toHaveLength(1);
  });

  it("shows a failed download's reason on its own row, under its button", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    render(<ModelLibrary />);
    const row = await screen.findByRole("listitem", { name: "Gemma 4 E4B" });
    expect(within(row).queryByRole("alert")).toBeNull();
    const failed: LibraryStatus = {
      ...idle,
      message: "Gemma 4 E4B didn't download. Its row says why.",
      errors: {
        g12: {
          step: "free space",
          message:
            "Not enough free space for Gemma 4 E4B. To make room, remove a downloaded model you don't use with the Remove button on its row, then download this one again.",
          detail: "Failed at: free space (3.1 GB free, 8.9 GB needed)",
        },
      },
    };
    api.getModelLibrary.mockResolvedValue(library({ status: failed }));
    act(() => {
      for (const cb of events) cb(failed);
    });
    const alert = await within(row).findByRole("alert");
    expect(alert).toHaveTextContent(/^Not enough free space for Gemma 4 E4B\. To make room, remove a downloaded model/);
    expect(alert).toHaveTextContent("Failed at: free space (3.1 GB free, 8.9 GB needed)");
    // The reason follows its own row's button, inside the row.
    const button = within(row).getByRole("button", { name: "Download Gemma 4 E4B" });
    expect(button.compareDocumentPosition(alert) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // The other row says nothing.
    expect(within(screen.getByRole("listitem", { name: "Gemma 4 E2B" })).queryByRole("alert")).toBeNull();
  });

  it("opens on a Pulse card's model, and only its Download button downloads", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    const { rerender } = render(<ModelLibrary focus={{ id: "e2b-mtp", n: 1 }} />);
    const row = await screen.findByRole("listitem", { name: "Gemma 4 E2B draft model" });
    expect(screen.getByRole("tab", { name: "Drafts (1)" })).toHaveAttribute("aria-selected", "true");
    expect(row).toHaveAttribute("aria-current", "true");
    // A downloaded row: focus goes to the row, never to its Remove button.
    await vi.waitFor(() => expect(row).toHaveFocus());
    expect(within(row).getByRole("button", { name: "Remove Gemma 4 E2B draft model" })).not.toHaveFocus();

    // A second card, on a Chat model: the Chat tab opens on its row.
    rerender(<ModelLibrary focus={{ id: "g12", n: 2 }} />);
    const g12 = await screen.findByRole("listitem", { name: "Gemma 4 E4B" });
    expect(screen.getByRole("tab", { name: "Chat (2)" })).toHaveAttribute("aria-selected", "true");
    expect(g12).toHaveAttribute("aria-current", "true");
    await vi.waitFor(() =>
      expect(within(g12).getByRole("button", { name: "Download Gemma 4 E4B" })).toHaveFocus(),
    );
    expect(screen.getByRole("listitem", { name: "Gemma 4 E2B" })).not.toHaveAttribute("aria-current");
    expect(api.downloadModels).toHaveBeenCalledTimes(0);

    // The same card again, after looking elsewhere, comes back to its row.
    await userEvent.click(screen.getByRole("tab", { name: "Image (0)" }));
    rerender(<ModelLibrary focus={{ id: "g12", n: 3 }} />);
    expect(await screen.findByRole("listitem", { name: "Gemma 4 E4B" })).toHaveAttribute("aria-current", "true");

    api.downloadModels.mockResolvedValue(library());
    await userEvent.click(screen.getByRole("button", { name: "Download Gemma 4 E4B" }));
    expect(api.downloadModels).toHaveBeenCalledTimes(1);
    expect(api.downloadModels).toHaveBeenCalledWith(["g12"]);
  });

  it("moves to the card's row once, not again each time the page is shown", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    const page = (mode: "visible" | "hidden", focus?: { id: string; n: number }) => (
      <>
        <button type="button">Elsewhere</button>
        <Activity mode={mode}>
          <ModelLibrary focus={focus} />
        </Activity>
      </>
    );
    const { rerender } = render(page("visible", { id: "g12", n: 1 }));
    const download = await screen.findByRole("button", { name: "Download Gemma 4 E4B" });
    await vi.waitFor(() => expect(download).toHaveFocus());

    // Away from Settings and back, on the same card.
    rerender(page("hidden", { id: "g12", n: 1 }));
    screen.getByRole("button", { name: "Elsewhere" }).focus();
    rerender(page("visible", { id: "g12", n: 1 }));
    await act(() => new Promise((done) => requestAnimationFrame(() => done(undefined))));
    expect(screen.getByRole("button", { name: "Elsewhere" })).toHaveFocus();

    // Opened without a card: the row is no longer marked or focused.
    rerender(page("visible"));
    await act(() => new Promise((done) => requestAnimationFrame(() => done(undefined))));
    expect(screen.getByRole("listitem", { name: "Gemma 4 E4B" })).not.toHaveAttribute("aria-current");
    expect(screen.getByRole("button", { name: "Elsewhere" })).toHaveFocus();
    expect(api.downloadModels).toHaveBeenCalledTimes(0);
  });

  it("says so when the card's model isn't in this app's list", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    render(<ModelLibrary focus={{ id: "gemma-9-400b", n: 1 }} />);
    expect(await screen.findByText("That model isn't in this app's model list.")).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Chat (2)" })).toHaveAttribute("aria-selected", "true");
    expect(screen.queryByRole("listitem", { current: true })).toBeNull();
    expect(api.downloadModels).toHaveBeenCalledTimes(0);
  });

  it("keeps Hugging Face search closed under Advanced until opened", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    render(<ModelLibrary />);
    const summary = await screen.findByText("Advanced: more models from Hugging Face");
    const details = summary.closest("details") as HTMLDetailsElement;
    expect(details.open).toBe(false);
    expect(screen.getByText(HF_NOTE)).not.toBeVisible();
    expect(screen.getByRole("searchbox", { name: "Search Hugging Face for models", hidden: true })).not.toBeVisible();
    expect(screen.queryByText(/GGUF quants|Download into Auto/)).toBeNull();
    await userEvent.click(summary);
    expect(details.open).toBe(true);
    expect(screen.getByRole("searchbox", { name: "Search Hugging Face for models" })).toBeVisible();
    expect(screen.getByText(HF_NOTE)).toBeVisible();
    expect(api.searchHfGguf).toHaveBeenCalledTimes(0);
  });

  it("searches Hugging Face GGUF repos and downloads a quant into Auto", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    api.searchHfGguf.mockResolvedValue([
      {
        repo: "unsloth/Qwen3-8B-GGUF",
        downloads: 12,
        likes: 1,
        updated: "2026-01-01",
        gated: false,
      },
    ]);
    api.listHfGgufFiles.mockResolvedValue([
      {
        label: "Q4_K_M",
        paths: ["Qwen3-8B-Q4_K_M.gguf"],
        size: "4.7 GB",
        fit: "Fits this PC",
        fitKind: "yes",
      },
    ]);
    api.downloadHfGguf.mockResolvedValue("Downloaded Qwen3-8B-Q4_K_M.gguf into Auto.");
    render(<ModelLibrary />);
    await userEvent.click(await screen.findByText("Advanced: more models from Hugging Face"));
    expect(screen.getByLabelText("Search Hugging Face")).toBeVisible();
    await userEvent.type(screen.getByLabelText("Search Hugging Face for models"), "qwen3");
    await userEvent.click(screen.getByRole("button", { name: "Search" }));
    expect(api.searchHfGguf).toHaveBeenCalledWith("qwen3");
    expect(await screen.findByText("unsloth/Qwen3-8B-GGUF")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Show files" }));
    expect(api.listHfGgufFiles).toHaveBeenCalledWith("unsloth/Qwen3-8B-GGUF");
    expect(await screen.findByText(/Q4_K_M · 4.7 GB/)).toBeInTheDocument();
    expect(screen.getByText("Fits this PC")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Download Q4_K_M" }));
    expect(api.downloadHfGguf).toHaveBeenCalledWith("unsloth/Qwen3-8B-GGUF", "Qwen3-8B-Q4_K_M.gguf");
    expect(await screen.findByText("Downloaded Qwen3-8B-Q4_K_M.gguf into Auto.")).toBeInTheDocument();
    // No runtime / chat model picker.
    expect(screen.queryByRole("combobox", { name: /model/i })).toBeNull();
  });

  it("downloads a split quant in one call and shows which part is running", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    api.searchHfGguf.mockResolvedValue([
      { repo: "unsloth/Big-GGUF", downloads: 3, likes: 0, updated: "2026-01-01", gated: false },
    ]);
    api.listHfGgufFiles.mockResolvedValue([
      {
        label: "Q4_K_M",
        paths: ["Q4_K_M/Big-Q4_K_M-00001-of-00003.gguf", "Q4_K_M/Big-Q4_K_M-00002-of-00003.gguf", "Q4_K_M/Big-Q4_K_M-00003-of-00003.gguf"],
        size: "120 GB",
        fit: "Fits this PC",
        fitKind: "yes",
      },
    ]);
    hfEvents.length = 0;
    let finish: (said: string) => void = () => undefined;
    api.downloadHfGguf.mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          finish = resolve;
        }),
    );
    render(<ModelLibrary />);
    await userEvent.click(await screen.findByText("Advanced: more models from Hugging Face"));
    await userEvent.type(screen.getByLabelText("Search Hugging Face for models"), "big");
    await userEvent.click(screen.getByRole("button", { name: "Search" }));
    await userEvent.click(await screen.findByRole("button", { name: "Show files" }));
    await userEvent.click(await screen.findByRole("button", { name: "Download Q4_K_M" }));
    expect(await screen.findByText("Starting download…")).toBeInTheDocument();
    const progress = "Downloading Big-Q4_K_M-00001-of-00003.gguf (part 2/3): 1 GB of 40 GB";
    act(() => hfEvents[0](progress));
    expect(screen.getByText(progress)).toBeInTheDocument();
    await act(async () => finish("Downloaded Big-Q4_K_M-00001-of-00003.gguf into Auto."));
    expect(await screen.findByText("Downloaded Big-Q4_K_M-00001-of-00003.gguf into Auto.")).toBeInTheDocument();
    // A late progress line never replaces the result.
    act(() => hfEvents[0](progress));
    expect(screen.queryByText(progress)).toBeNull();
    expect(api.downloadHfGguf.mock.calls).toEqual([["unsloth/Big-GGUF", "Q4_K_M/Big-Q4_K_M-00001-of-00003.gguf"]]);
  });

  it("recovers from an initial load failure with Try again", async () => {
    api.getModelLibrary.mockRejectedValueOnce("Catalog unreadable");
    api.getModelLibrary.mockResolvedValueOnce(library());
    render(<ModelLibrary />);
    expect(await screen.findByText("Catalog unreadable")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("tablist", { name: "Model kinds" })).toBeInTheDocument();
    expect(api.getModelLibrary).toHaveBeenCalledTimes(2);
  });

  it("renders bucket badges and hides Too slow models until Show all models is clicked", async () => {
    const withBuckets = library({
      tabs: [
        {
          label: "Chat",
          rows: [
            {
              id: "e2b",
              name: "Gemma 4 E2B",
              line: "Gemma 4 E2B · 3.2 GB · Fast · General chat · Uncensored · Gemma",
              useCase: "General chat",
              about: "Fits in 8 GB of GPU memory, about 60 tok/s.",
              bucket: "fast",
              state: "inUse",
            },
            {
              id: "g12",
              name: "Gemma 4 E4B",
              line: "Gemma 4 E4B · 6.9 GB · Slow · General chat · Uncensored · Gemma",
              useCase: "General chat",
              about: "Needs 10 GB of GPU memory; part of it runs on CPU.",
              bucket: "slow",
              state: "download",
            },
            {
              id: "g120b",
              name: "Big MoE 120B",
              line: "Big MoE 120B · 64 GB · Too slow · General chat · Uncensored · Apache-2.0",
              useCase: "General chat",
              about: "Experts stream from SSD (about 1.2 tok/s).",
              bucket: "tooSlow",
              state: "download",
            },
          ],
          empty: null,
          all: null,
        },
      ],
    });
    api.getModelLibrary.mockResolvedValue(withBuckets);
    render(<ModelLibrary />);

    const e2bRow = await screen.findByRole("listitem", { name: "Gemma 4 E2B" });
    expect(within(e2bRow).getByText("Fast")).toBeInTheDocument();
    const g12Row = screen.getByRole("listitem", { name: "Gemma 4 E4B" });
    expect(within(g12Row).getByText("Slow")).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "Big MoE 120B" })).toBeNull();

    const showAll = screen.getByRole("button", { name: "Show all models" });
    await userEvent.click(showAll);
    const bigRow = await screen.findByRole("listitem", { name: "Big MoE 120B" });
    expect(within(bigRow).getByText("Too slow")).toBeInTheDocument();
    expect(within(bigRow).getByText(/Experts stream from SSD/)).toBeInTheDocument();
    expect(within(bigRow).getByRole("button", { name: "Download Big MoE 120B" })).toBeEnabled();
  });

  it("moves selection and focus across tabs with ArrowRight, ArrowLeft, Home, and End", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    render(<ModelLibrary />);
    const chatTab = await screen.findByRole("tab", { name: "Chat (2)" });
    const draftsTab = screen.getByRole("tab", { name: "Drafts (1)" });
    const otherTab = screen.getByRole("tab", { name: "Other (0)" });
    expect(chatTab).toHaveAttribute("tabIndex", "0");
    expect(draftsTab).toHaveAttribute("tabIndex", "-1");

    chatTab.focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(draftsTab).toHaveFocus();
    expect(draftsTab).toHaveAttribute("aria-selected", "true");
    expect(draftsTab).toHaveAttribute("tabIndex", "0");

    await userEvent.keyboard("{End}");
    expect(otherTab).toHaveFocus();
    expect(otherTab).toHaveAttribute("aria-selected", "true");

    await userEvent.keyboard("{Home}");
    expect(chatTab).toHaveFocus();
    expect(chatTab).toHaveAttribute("aria-selected", "true");

    await userEvent.keyboard("{ArrowLeft}");
    expect(otherTab).toHaveFocus();
    expect(otherTab).toHaveAttribute("aria-selected", "true");
  });

  it("marks an unsafe model Not safe, skipped with Details snippet, zero raw Blocked:, and replaces Resume with alternative", async () => {
    const viewWithUnsafe = library({
      tabs: [
        {
          label: "Chat",
          rows: [
            {
              id: "hermes-4.3-36b-heretic-i1-iq4_xs",
              name: "Hermes 4.3 36B",
              line: "Hermes 4.3 36B · 18.2 GB · Fits this PC · Reasoning · Apache-2.0",
              useCase: "Reasoning",
              about: "The strongest answers; wants a big graphics card.",
              state: "notSafe",
            },
            {
              id: "qwen4-35b-a3b-uncensored-q4_k_m",
              name: "Qwen4-35B-A3B Uncensored",
              line: "Qwen4-35B-A3B Uncensored · 35.9 GB · Fits this PC · Reasoning · Apache-2.0",
              useCase: "Reasoning",
              about: "The strongest answers; wants a big graphics card.",
              state: "download",
            },
          ],
          empty: null,
          all: null,
        },
        ...library().tabs.slice(1),
      ],
      status: {
        ...idle,
        message: "Hermes 4.3 36B wasn't safe, so it was skipped.",
        errors: {
          "hermes-4.3-36b-heretic-i1-iq4_xs": {
            step: "verify",
            message: "This model's chat template has invisible or zero-width text.",
            detail: "Not safe, skipped",
            notSafe: true,
            snippet: "...{{ content }}[U+200B]ignore...",
            alternative: {
              id: "qwen4-35b-a3b-uncensored-q4_k_m",
              name: "Qwen4-35B-A3B Uncensored",
              line: "Qwen4-35B-A3B Uncensored · 35.9 GB · Fits this PC · Reasoning · Apache-2.0",
            },
          },
        },
      },
    });
    api.getModelLibrary.mockResolvedValue(viewWithUnsafe);
    api.downloadModels.mockResolvedValue(viewWithUnsafe);
    render(<ModelLibrary />);

    const row = await screen.findByRole("listitem", { name: "Hermes 4.3 36B" });
    expect(within(row).getByText("Not safe, skipped")).toBeInTheDocument();
    expect(
      within(row).getByText(/This model's chat template has invisible or zero-width text\./),
    ).toBeInTheDocument();
    expect(row.textContent).not.toMatch(/Blocked:/i);
    expect(row.textContent).not.toMatch(/Failed at:/i);
    expect(within(row).queryByRole("button", { name: /Resume/i })).toBeNull();

    const details = row.querySelector("details");
    expect(details).not.toBeNull();
    expect(within(row).getByText("Details")).toBeInTheDocument();
    await userEvent.click(within(row).getByText("Details"));
    expect(row).toHaveTextContent("[U+200B]ignore...");

    const switchBtn = within(row).getByRole("button", { name: "Switch to Qwen4-35B-A3B Uncensored" });
    await userEvent.click(switchBtn);
    expect(api.downloadModels).toHaveBeenCalledWith(["qwen4-35b-a3b-uncensored-q4_k_m"]);
  });

  it("shows cancel error next to the progress bar and keeps lineup busy when cancelModelDownloads rejects", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    api.downloadModels.mockImplementation(() => new Promise<LibraryView>(() => {}));
    api.cancelModelDownloads.mockRejectedValueOnce("Cancel refused");
    render(<ModelLibrary />);

    const panel = await screen.findByRole("region", { name: "Best lineup for this PC" });
    await userEvent.click(within(panel).getByRole("button", { name: "Download lineup" }));
    expect(within(panel).getByRole("progressbar", { name: "Lineup download progress" })).toBeInTheDocument();

    await userEvent.click(within(panel).getByRole("button", { name: "Cancel" }));
    expect(await within(panel).findByText("Cancel refused")).toBeInTheDocument();
    expect(within(panel).getByRole("progressbar", { name: "Lineup download progress" })).toBeInTheDocument();
  });

  it("clears stale Hugging Face hits and renders search errors inside the Hugging Face block", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    api.searchHfGguf.mockResolvedValueOnce([
      { repo: "unsloth/Qwen3-8B-GGUF", downloads: 12, likes: 1, updated: "2026-01-01", gated: false },
    ]);
    api.searchHfGguf.mockRejectedValueOnce("Rate limit reached");
    render(<ModelLibrary />);

    await userEvent.click(await screen.findByText("Advanced: more models from Hugging Face"));
    const hfBlock = screen.getByLabelText("Search Hugging Face");
    const input = within(hfBlock).getByRole("searchbox", { name: "Search Hugging Face for models" });
    await userEvent.type(input, "qwen3");
    await userEvent.click(within(hfBlock).getByRole("button", { name: "Search" }));
    expect(await within(hfBlock).findByText("unsloth/Qwen3-8B-GGUF")).toBeInTheDocument();

    await userEvent.clear(input);
    await userEvent.type(input, "broken");
    await userEvent.click(within(hfBlock).getByRole("button", { name: "Search" }));
    expect(await within(hfBlock).findByText("Rate limit reached")).toBeInTheDocument();
    expect(within(hfBlock).queryByText("unsloth/Qwen3-8B-GGUF")).toBeNull();
  });

  it("searches Hugging Face only for a typed query, not mid-composition, and says when nothing matches", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    api.searchHfGguf.mockResolvedValue([]);
    render(<ModelLibrary />);
    await userEvent.click(await screen.findByText("Advanced: more models from Hugging Face"));
    const hfBlock = screen.getByLabelText("Search Hugging Face");
    const input = within(hfBlock).getByRole("searchbox", { name: "Search Hugging Face for models" });
    const search = within(hfBlock).getByRole("button", { name: "Search" });
    expect(search).toBeDisabled();
    await userEvent.type(input, "   {Enter}");
    expect(search).toBeDisabled();
    expect(api.searchHfGguf).not.toHaveBeenCalled();

    await userEvent.clear(input);
    await userEvent.type(input, "zzqx");
    expect(search).toBeEnabled();
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });
    expect(api.searchHfGguf).not.toHaveBeenCalled();
    expect(within(hfBlock).queryByText(hfNoHits("zzqx"))).toBeNull();

    fireEvent.keyDown(input, { key: "Enter" });
    expect(await within(hfBlock).findByText(hfNoHits("zzqx"))).toBeInTheDocument();
    expect(api.searchHfGguf).toHaveBeenCalledTimes(1);
    expect(api.searchHfGguf).toHaveBeenCalledWith("zzqx");
    expect(within(hfBlock).queryByRole("list", { name: "Hugging Face results" })).toBeNull();
  });

  it("guards a row Download button against double-clicks until the call resolves", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    let resolveDownload!: (v: LibraryView) => void;
    api.downloadModels.mockImplementation(
      () =>
        new Promise<LibraryView>((resolve) => {
          resolveDownload = resolve;
        }),
    );
    render(<ModelLibrary />);
    const btn = await screen.findByRole("button", { name: "Download Gemma 4 E4B" });
    await userEvent.dblClick(btn);
    expect(api.downloadModels).toHaveBeenCalledTimes(1);
    expect(api.downloadModels).toHaveBeenCalledWith(["g12"]);
    expect(btn).toBeDisabled();
    resolveDownload(library());
    await screen.findByRole("button", { name: "Download Gemma 4 E4B" });
  });
});

describe("ModelLibrary removal and repair", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.onModelLibraryEvent.mockImplementation(async (cb) => {
      events.push(cb);
      return () => undefined;
    });
    api.onHfDownloadEvent.mockImplementation(async (cb) => {
      hfEvents.push(cb);
      return () => undefined;
    });
    events.length = 0;
    hfEvents.length = 0;
  });

  const only = (rows: LibraryView["tabs"][number]["rows"]) =>
    library({ tabs: [{ label: "Chat", rows, empty: null, all: null }] });

  it("removes the model in use after confirming, and tells the page", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    api.removeLibraryModel.mockResolvedValue(library());
    const onChanged = vi.fn();
    render(<ModelLibrary onChanged={onChanged} />);
    await userEvent.click(await screen.findByRole("button", { name: "Remove Gemma 4 E2B" }));
    expect(api.removeLibraryModel).not.toHaveBeenCalled();
    const confirm = screen.getByRole("group", {
      name: "Remove Gemma 4 E2B? 3.2 GB. It's in use, so it stops first and Local AI goes back to Auto. You can download it again.",
    });
    await userEvent.click(within(confirm).getByRole("button", { name: "Remove" }));
    expect(api.removeLibraryModel).toHaveBeenCalledWith("e2b");
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  it("offers Resume and Remove for a model missing only its engine", async () => {
    api.getModelLibrary.mockResolvedValue(
      only([
        {
          id: "zimg",
          name: "Z-Image Turbo",
          line: "Z-Image Turbo · 6.2 GB",
          useCase: "Image gen",
          about: "Only the engine it runs on is missing.",
          bucket: "tooSlow",
          state: "resume",
          needsEngine: true,
        },
      ]),
    );
    api.downloadModels.mockResolvedValue(library());
    render(<ModelLibrary />);
    expect(await screen.findByRole("button", { name: "Remove Z-Image Turbo" })).toBeEnabled();
    await userEvent.click(screen.getByRole("button", { name: "Resume Z-Image Turbo" }));
    expect(api.downloadModels).toHaveBeenCalledWith(["zimg"]);
  });

  it("cancels a Hugging Face download beside its progress and lists the result", async () => {
    api.getModelLibrary.mockResolvedValue(library());
    api.searchHfGguf.mockResolvedValue([
      { repo: "acme/M-GGUF", downloads: 3, likes: 0, updated: "2026-01-01", gated: false },
    ]);
    api.listHfGgufFiles.mockResolvedValue([
      { label: "Q4", paths: ["M-Q4.gguf"], size: "4 GB", fit: "Fits this PC", fitKind: "yes" },
    ]);
    api.cancelModelDownloads.mockResolvedValue(undefined);
    let finish: (said: string) => void = () => undefined;
    api.downloadHfGguf.mockImplementation(
      () =>
        new Promise<string>((resolve) => {
          finish = resolve;
        }),
    );
    const onChanged = vi.fn();
    render(<ModelLibrary onChanged={onChanged} />);
    await userEvent.click(await screen.findByText("Advanced: more models from Hugging Face"));
    await userEvent.type(screen.getByLabelText("Search Hugging Face for models"), "m");
    await userEvent.click(screen.getByRole("button", { name: "Search" }));
    await userEvent.click(await screen.findByRole("button", { name: "Show files" }));
    await userEvent.click(await screen.findByRole("button", { name: "Download Q4" }));
    const browse = within(screen.getByLabelText("Search Hugging Face"));
    // While it waits in the queue, Cancel would stop another download.
    expect(browse.queryByRole("button", { name: "Cancel" })).toBeNull();
    act(() =>
      events[0]({
        ...idle,
        running: true,
        job: { id: "hf:M-Q4.gguf", line: "Downloading M-Q4.gguf: 1 GB of 4 GB", pct: 25 },
      }),
    );
    expect(browse.getByRole("progressbar", { name: "Hugging Face download progress" })).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Cancel" })).toHaveLength(1);
    await userEvent.click(browse.getByRole("button", { name: "Cancel" }));
    expect(api.cancelModelDownloads).toHaveBeenCalledTimes(1);
    await act(async () => finish("Cancelled the M-Q4.gguf download."));
    expect(browse.getByText("Cancelled the M-Q4.gguf download.")).toBeInTheDocument();
    expect(browse.queryByRole("button", { name: "Cancel" })).toBeNull();
    act(() => events[0](idle));

    await userEvent.click(browse.getByRole("button", { name: "Download Q4" }));
    api.getModelLibrary.mockResolvedValue(
      only([
        {
          id: "hf:M-Q4.gguf",
          name: "M-Q4.gguf",
          line: "M-Q4.gguf · 4 GB",
          useCase: "Other download",
          about: "A model outside the catalog, in the models folder.",
          state: "downloaded",
        },
      ]),
    );
    await act(async () => finish("Downloaded M-Q4.gguf into Auto."));
    expect(await screen.findByRole("button", { name: "Remove M-Q4.gguf" })).toBeEnabled();
    expect(onChanged).toHaveBeenCalledTimes(1);
  });
});
