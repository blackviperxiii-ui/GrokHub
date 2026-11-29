import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { FluidGrid, PageShell, ProseMeasure, SplitPane } from "./LayoutPrimitives";

describe("LayoutPrimitives", () => {
  it("renders PageShell with full-area shell marker and custom tag", () => {
    render(
      <PageShell as="main" className="home" aria-label="Home workspace">
        <span>Content</span>
      </PageShell>,
    );
    const el = screen.getByRole("main", { name: "Home workspace" });
    expect(el).toHaveClass("page-shell", "home");
    expect(el).toHaveAttribute("data-layout-shell", "true");
  });

  it("renders FluidGrid with optional minItemWidth CSS custom property and list tag", () => {
    render(
      <FluidGrid as="ul" minItemWidth="220px" className="cards" aria-label="Grid items">
        <li>One</li>
      </FluidGrid>,
    );
    const grid = screen.getByRole("list", { name: "Grid items" });
    expect(grid).toHaveClass("fluid-grid", "cards");
    expect(grid.style.getPropertyValue("--grid-min")).toBe("220px");
  });

  it("renders ProseMeasure with data-prose attribute for readable line length", () => {
    render(
      <ProseMeasure as="p" className="lede">
        Readable running copy inside a wide page.
      </ProseMeasure>,
    );
    const p = screen.getByText("Readable running copy inside a wide page.");
    expect(p).toHaveClass("prose-measure", "lede");
    expect(p).toHaveAttribute("data-prose", "true");
  });

  it("renders SplitPane with custom ratio CSS variable", () => {
    render(
      <SplitPane ratio="minmax(0, 2fr) minmax(300px, 1fr)" data-testid="split">
        <div>Primary</div>
        <div>Detail</div>
      </SplitPane>,
    );
    const pane = screen.getByTestId("split");
    expect(pane).toHaveClass("split-pane");
    expect(pane.style.getPropertyValue("--split-cols")).toBe("minmax(0, 2fr) minmax(300px, 1fr)");
  });
});
