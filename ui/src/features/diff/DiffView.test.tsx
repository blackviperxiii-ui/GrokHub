import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { DiffView } from "./DiffView";

describe("DiffView", () => {
  it("renders visually-hidden column headers with scope=col in unified and split layouts", () => {
    const diff = {
      path: "src/a.ts",
      text: "@@ -1 +1 @@\n-const a = 1;\n+const a = 2;\n",
      cut: false,
    };

    const { rerender } = render(<DiffView diff={diff} layout="unified" />);
    const unifiedCols = screen.getAllByRole("columnheader");
    expect(unifiedCols.map((th) => th.textContent)).toEqual(["Old", "New", "Line"]);
    for (const th of unifiedCols) expect(th).toHaveAttribute("scope", "col");

    rerender(<DiffView diff={diff} layout="split" />);
    const splitCols = screen.getAllByRole("columnheader");
    expect(splitCols.map((th) => th.textContent)).toEqual(["Old line", "Old", "New line", "New"]);
    for (const th of splitCols) expect(th).toHaveAttribute("scope", "col");
  });
});
