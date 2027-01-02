import { render, screen, fireEvent } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { SkippedPreview, thumbnailDimensions } from "./SkippedPreview";
import skippedCss from "./SkippedPreview.css?raw";

// Minimal 1x1 PNG encoded in base64 (valid PNG IHDR header: width=1, height=1).
const PNG_1X1 =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const PNG_OTHER =
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAADCAYAAAC56t6BAAAAEklEQVR42mNk+M9QzwAEjDAGACcqAwM1yF5XAAAAAElFTkSuQmCC";

describe("SkippedPreview", () => {
  it("renders embedded thumbnail with alt text and status announcement", () => {
    render(
      <SkippedPreview
        model="projects/big-vase.3mf"
        thumbnail={PNG_1X1}
        variant="viewport"
        actions={<button type="button">Lay out and slice</button>}
      />,
    );
    const img = screen.getByRole("img", { name: /big-vase\.3mf/i });
    expect(img).toHaveAttribute("src", PNG_1X1);
    expect(img).toHaveAttribute("width", "1");
    expect(img).toHaveAttribute("height", "1");
    expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");
    expect(screen.getByRole("button", { name: "Lay out and slice" })).toBeVisible();
  });

  it("decodes PNG dimensions from data URI and rejects non-image URIs", () => {
    expect(thumbnailDimensions(PNG_1X1)).toEqual({ width: 1, height: 1 });
    expect(thumbnailDimensions(PNG_OTHER)).toEqual({ width: 2, height: 3 });
    expect(thumbnailDimensions("https://example.invalid/thumb.png")).toBeNull();
  });

  it("renders text-only fallback when thumbnail is missing or unsafe", () => {
    const { rerender } = render(<SkippedPreview model="part.3mf" thumbnail={null} />);
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");

    rerender(<SkippedPreview model="part.3mf" thumbnail="https://evil.invalid/pic.png" />);
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");
  });

  it("falls back to text-only when an image fails to decode and recovers for a new thumbnail", () => {
    const { rerender } = render(<SkippedPreview model="first.3mf" thumbnail={PNG_1X1} />);
    const img = screen.getByRole("img", { name: /first\.3mf/i });
    fireEvent.error(img);
    expect(screen.queryByRole("img")).not.toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("Preview skipped — slicing still works");

    rerender(<SkippedPreview model="second.3mf" thumbnail={PNG_OTHER} />);
    const nextImg = screen.getByRole("img", { name: /second\.3mf/i });
    expect(nextImg).toHaveAttribute("src", PNG_OTHER);
  });

  it("keeps fluid layout rules, container query, and plate auto-fit grid in SkippedPreview.css", () => {
    expect(skippedCss).toContain("container: skipped-preview / inline-size");
    expect(skippedCss).toContain("@container skipped-preview (min-width: 1100px)");
    expect(skippedCss).toContain("max-height: min(28vh, 200px)");
    expect(skippedCss).toContain("max-height: min(32vh, 340px)");
    expect(skippedCss).toContain("max-height: min(32vh, 440px)");
    expect(skippedCss).toContain("repeat(auto-fit, minmax(min(100%, 240px), 1fr))");
    expect(skippedCss).toContain("overflow-wrap: anywhere");
    expect(skippedCss).toContain("min-width: 0");
  });
});
