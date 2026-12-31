import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { LibraryStatus } from "../../api";
import {
  OFFLINE_OFFER_QUESTION,
  OFFLINE_STILL_NOT_READY,
  OfflineOffer,
  statusErrorFor,
} from "./OfflineOffer";

function baseStatus(over: Partial<LibraryStatus> = {}): LibraryStatus {
  return {
    job: null,
    queued: 0,
    message: null,
    errors: {},
    running: false,
    ...over,
  };
}

describe("statusErrorFor", () => {
  it("returns the matching model error message first", () => {
    const status = baseStatus({
      errors: {
        other: { step: "download", message: "Other error.", detail: "detail" },
        target: { step: "free space", message: "Disk is full.", detail: "need 2 GB" },
      },
    });
    expect(statusErrorFor(["target"], status)).toBe("Disk is full.");
  });

  it("falls back to detail when message is empty", () => {
    const status = baseStatus({
      errors: {
        target: { step: "verify", message: "", detail: "Checksum mismatch" },
      },
    });
    expect(statusErrorFor(["target"], status)).toBe("Checksum mismatch");
  });

  it("falls back to another model error if requested id is absent", () => {
    const status = baseStatus({
      errors: {
        drafter: { step: "download", message: "Network dropped.", detail: "timeout" },
      },
    });
    expect(statusErrorFor(["main"], status)).toBe("Network dropped.");
  });

  it("treats stop messages as errors and ignores normal completion lines", () => {
    expect(statusErrorFor(["a"], baseStatus({ message: "Cancelled the model download." }))).toBe(
      "Cancelled the model download.",
    );
    expect(statusErrorFor(["a"], baseStatus({ message: "Sample model didn't download." }))).toBe(
      "Sample model didn't download.",
    );
    expect(statusErrorFor(["a"], baseStatus({ message: "Downloaded Sample model." }))).toBeNull();
  });
});

describe("OfflineOffer", () => {
  it("renders nothing when idle", () => {
    const { container } = render(
      <OfflineOffer
        phase={{ kind: "idle" }}
        onAccept={() => {}}
        onDecline={() => {}}
        onCancelDownload={() => {}}
      />,
    );
    expect(container).toBeEmptyDOMElement();
  });

  it("renders asking row with Yes, No, and optional Set up Local AI link", async () => {
    const onAccept = vi.fn();
    const onDecline = vi.fn();
    const onOpenLocalAi = vi.fn();
    render(
      <OfflineOffer
        phase={{ kind: "asking" }}
        onAccept={onAccept}
        onDecline={onDecline}
        onCancelDownload={() => {}}
        onOpenLocalAi={onOpenLocalAi}
      />,
    );
    expect(screen.getByText(OFFLINE_OFFER_QUESTION)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Yes" }));
    await userEvent.click(screen.getByRole("button", { name: "No" }));
    await userEvent.click(screen.getByRole("button", { name: "Set up Local AI" }));
    expect(onAccept).toHaveBeenCalledTimes(1);
    expect(onDecline).toHaveBeenCalledTimes(1);
    expect(onOpenLocalAi).toHaveBeenCalledTimes(1);
  });

  it("renders downloading progress, queued text, and disables button while cancelling", () => {
    const { rerender } = render(
      <OfflineOffer
        phase={{
          kind: "downloading",
          pct: 42.9,
          line: "Downloading local model",
          queued: 2,
          canceling: false,
        }}
        onAccept={() => {}}
        onDecline={() => {}}
        onCancelDownload={() => {}}
      />,
    );
    expect(screen.getByText("Downloading local model (42%)")).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "Recommended local model download" })).toHaveAttribute(
      "value",
      "42",
    );
    expect(screen.getByText("2 more models queued after this one.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel download" })).toBeEnabled();
    expect(document.activeElement).toHaveTextContent("Downloading local model (42%)");

    rerender(
      <OfflineOffer
        phase={{
          kind: "downloading",
          pct: 42.9,
          line: "Downloading local model",
          queued: 1,
          canceling: true,
        }}
        onAccept={() => {}}
        onDecline={() => {}}
        onCancelDownload={() => {}}
      />,
    );
    expect(screen.getByText("1 more model queued after this one.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancelling…" })).toBeDisabled();
  });

  it("renders notReady and error phases with focus moved to the status line", async () => {
    const onOpenLocalAi = vi.fn();
    const { rerender } = render(
      <OfflineOffer
        phase={{ kind: "notReady", reason: OFFLINE_STILL_NOT_READY }}
        onAccept={() => {}}
        onDecline={() => {}}
        onCancelDownload={() => {}}
        onOpenLocalAi={onOpenLocalAi}
      />,
    );
    expect(screen.getByText(OFFLINE_STILL_NOT_READY)).toBeInTheDocument();
    expect(document.activeElement).toHaveTextContent(OFFLINE_STILL_NOT_READY);

    rerender(
      <OfflineOffer
        phase={{ kind: "error", message: "Connection timed out." }}
        onAccept={() => {}}
        onDecline={() => {}}
        onCancelDownload={() => {}}
        onOpenLocalAi={onOpenLocalAi}
      />,
    );
    expect(screen.getByText("Connection timed out.")).toBeInTheDocument();
    expect(document.activeElement).toHaveTextContent("Connection timed out.");
    await userEvent.click(screen.getByRole("button", { name: "Set up Local AI" }));
    expect(onOpenLocalAi).toHaveBeenCalledTimes(1);
  });
});
