import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const shell = vi.hoisted(() => ({
  on: false,
  call: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
}));
vi.mock("../../transport", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../transport")>()),
  inShell: () => shell.on,
  call: shell.call,
}));

import { Lightbox, lightboxWheelScale } from "./Lightbox";

const PNG = "data:image/png;base64,iVBORw==";

beforeEach(() => {
  shell.on = false;
  shell.call.mockReset();
});

describe("Lightbox Download", () => {
  it("in the desktop app asks the shell to save the picture with its name", async () => {
    shell.on = true;
    shell.call.mockResolvedValue("/home/user/Pictures/cabin.png");
    render(<Lightbox src={PNG} name="cabin.png" onClose={() => {}} />);
    const box = screen.getByRole("dialog", { name: "Image" });
    expect(within(box).queryByRole("link", { name: "Download" })).toBeNull();

    await userEvent.click(within(box).getByRole("button", { name: "Download" }));
    expect(shell.call).toHaveBeenCalledTimes(1);
    expect(shell.call).toHaveBeenCalledWith("save_media_as", { name: "cabin.png", dataUrl: PNG });
    expect(await within(box).findByRole("status")).toHaveTextContent("Saved to /home/user/Pictures/cabin.png");
  });

  it("in the desktop app says so when the save fails, and a cancel says nothing", async () => {
    shell.on = true;
    shell.call.mockRejectedValueOnce("disk full").mockResolvedValueOnce(null);
    render(<Lightbox src={PNG} name="cabin.png" onClose={() => {}} />);
    const box = screen.getByRole("dialog", { name: "Image" });
    await userEvent.click(within(box).getByRole("button", { name: "Download" }));
    expect(await within(box).findByRole("status")).toHaveTextContent("Couldn't save cabin.png: disk full");

    await userEvent.click(within(box).getByRole("button", { name: "Download" }));
    await waitFor(() => expect(shell.call).toHaveBeenCalledTimes(2));
    expect(within(box).queryByRole("status")).toBeNull();
  });

  it("in the web app stays a download link", () => {
    render(<Lightbox src={PNG} name="cabin.png" onClose={() => {}} />);
    const link = within(screen.getByRole("dialog", { name: "Image" })).getByRole("link", { name: "Download" });
    expect(link).toHaveAttribute("href", PNG);
    expect(link).toHaveAttribute("download", "cabin.png");
    expect(shell.call).not.toHaveBeenCalled();
  });
});

describe("Lightbox wheel zoom and labels", () => {
  it("a small trackpad step zooms a little, not a whole 0.5 step", () => {
    render(<Lightbox src={PNG} name="cabin.png" alt="Cabin" onClose={() => {}} />);
    const dialog = screen.getByRole("dialog", { name: "Image" });
    const img = within(dialog).getByRole("img", { name: "Cabin" });

    fireEvent.wheel(dialog, { deltaY: -10 });
    const once = Number(img.getAttribute("data-scale"));
    expect(once).toBe(1.034);
    expect(once - 1).toBeLessThan(0.5);

    // A flick of 30 small events stays well short of 400%.
    for (let i = 0; i < 30; i += 1) fireEvent.wheel(dialog, { deltaY: -4 });
    expect(Number(img.getAttribute("data-scale"))).toBeLessThan(1.6);
  });

  it("the wheel listener is not passive, so the page under the picture doesn't scroll", () => {
    render(<Lightbox src={PNG} name="cabin.png" onClose={() => {}} />);
    const dialog = screen.getByRole("dialog", { name: "Image" });
    const event = new WheelEvent("wheel", { deltaY: -100, bubbles: true, cancelable: true });
    dialog.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });

  it("lightboxWheelScale follows deltaY and stays between 100% and 400%", () => {
    expect(lightboxWheelScale(1, -300)).toBe(2.718);
    expect(lightboxWheelScale(2, 120)).toBe(1.341);
    expect(lightboxWheelScale(1, 300)).toBe(1);
    expect(lightboxWheelScale(3.9, -3000)).toBe(4);
  });

  it("a clip is announced as a video", () => {
    render(<Lightbox src="data:video/mp4;base64,AAAA" name="clip.mp4" video onClose={() => {}} />);
    expect(screen.getByRole("dialog", { name: "Video" })).toBeVisible();
    expect(screen.queryByRole("dialog", { name: "Image" })).toBeNull();
  });
});
