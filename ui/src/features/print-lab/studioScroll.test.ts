import { afterEach, describe, expect, it } from "vitest";
import printLabCss from "./PrintLab.css?raw";
import studioCss from "./Studio.css?raw";

const SHEET = `${printLabCss}\n${studioCss}`;

function mountStudio(layout: "wide" | "rail" | "stacked") {
  const style = document.createElement("style");
  style.textContent = SHEET;
  document.head.appendChild(style);
  const page = document.createElement("section");
  page.className = "print-lab page-shell";
  page.dataset.studio = layout;
  page.innerHTML = `
    <div class="print-lab-body">
      <div role="tabpanel">
        <div class="studio">
          <div class="studio-canvas">
            <div class="studio-canvas-bar"></div>
            <div class="studio-plate">
              <section class="slice-plate">
                <div class="slice-plate-stage"></div>
                <div class="slice-plate-bar"></div>
              </section>
            </div>
          </div>
          <div class="studio-inspector">
            <div class="studio-scroll"></div>
          </div>
          <div class="studio-layers"></div>
        </div>
      </div>
    </div>
  `;
  document.body.appendChild(page);
  return page;
}

afterEach(() => {
  document.head.querySelectorAll("style").forEach((node) => node.remove());
  document.body.replaceChildren();
});

describe("Studio scroll", () => {
  it("keeps the page still in wide and rail layouts", () => {
    for (const layout of ["wide", "rail"] as const) {
      const page = mountStudio(layout);
      const body = page.querySelector(".print-lab-body");
      expect(getComputedStyle(page).overflowY).toBe("hidden");
      expect(getComputedStyle(body!).minHeight).toBe("0px");
      page.remove();
    }
  });

  it("scrolls a long build-plate pane inside wide and rail Studio", () => {
    for (const layout of ["wide", "rail"] as const) {
      const page = mountStudio(layout);
      const canvas = page.querySelector(".studio-canvas");
      const plate = page.querySelector(".studio-plate");
      expect(getComputedStyle(page).overflowY).toBe("hidden");
      expect(getComputedStyle(canvas!).overflowY).not.toBe("auto");
      expect(getComputedStyle(plate!).overflowY).toBe("auto");
      expect(getComputedStyle(plate!).minHeight).toBe("0px");
      page.remove();
    }
  });

  it("lets the stacked layout scroll as a page", () => {
    const page = mountStudio("stacked");
    expect(getComputedStyle(page).overflowY).toBe("auto");
    expect(getComputedStyle(page.querySelector(".studio-plate")!).overflowY).not.toBe("auto");
  });

  it("bounds Prepare-to-print Details scrolling inside its own pre without trapping page scroll", () => {
    const page = mountStudio("wide");
    const inspector = page.querySelector(".studio-inspector")!;
    const foot = document.createElement("div");
    foot.className = "studio-foot";
    foot.innerHTML = `
      <section class="studio-flow" data-kind="stopped">
        <div class="studio-flow-row"><p role="alert">Stopped before the print.</p></div>
        <details class="studio-flow-details" open>
          <summary>Details</summary>
          <div class="studio-flow-details-body">
            <pre><code>retraction_distances_when_cut: 30 not in range [10, 18]</code></pre>
          </div>
        </details>
      </section>
    `;
    inspector.appendChild(foot);
    const pre = foot.querySelector("pre")!;
    const style = getComputedStyle(pre);
    expect(style.overflowY).toBe("auto");
    expect(style.overflowX).toBe("hidden");
    expect(style.overscrollBehavior).toBe("contain");
    expect(style.whiteSpace).toBe("pre-wrap");
  });
});
