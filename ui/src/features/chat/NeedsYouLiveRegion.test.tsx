import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { NeedsYouNotice } from "../rail/NeedsYouCard";
import { NEEDS_YOU_ANNOUNCE_LABEL, NeedsYouLiveRegion } from "./NeedsYouLiveRegion";

const elicit: NeedsYouNotice = {
  id: "el-1",
  index: 2,
  kind: "elicit",
  title: "Question: Deployment plan",
};

const confirm: NeedsYouNotice = {
  id: "hs-1",
  index: 3,
  kind: "confirm",
  title: "Confirm: qa-walkthrough",
};

function region() {
  return screen.getByRole("status", { name: NEEDS_YOU_ANNOUNCE_LABEL });
}

describe("NeedsYouLiveRegion", () => {
  it("puts an elicit question in a polite live region", () => {
    render(<NeedsYouLiveRegion notices={[elicit]} />);
    const live = region();
    expect(live).toHaveAttribute("aria-live", "polite");
    expect(live).toHaveTextContent("Needs you: Question: Deployment plan");
  });

  it("puts a Needs-you confirm in a polite live region", () => {
    render(<NeedsYouLiveRegion notices={[confirm]} />);
    expect(region()).toHaveTextContent("Needs you: Confirm: qa-walkthrough");
  });

  it("leaves the live region empty when nothing needs you", () => {
    render(<NeedsYouLiveRegion notices={[]} />);
    expect(region()).toHaveTextContent("");
  });

  it("does not change the announcement when the same notices stay", () => {
    const { rerender } = render(<NeedsYouLiveRegion notices={[elicit]} />);
    expect(region()).toHaveTextContent("Needs you: Question: Deployment plan");
    rerender(<NeedsYouLiveRegion notices={[elicit]} />);
    expect(region()).toHaveTextContent("Needs you: Question: Deployment plan");
  });
});
