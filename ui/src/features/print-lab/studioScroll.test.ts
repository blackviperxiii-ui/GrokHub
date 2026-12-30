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
          <div class="studio-layers"></div>
          <div class="studio-scroll"></div>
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
  it("keeps a single vertical scroller in wide and rail layouts", () => {
    for (const layout of ["wide", "rail"] as const) {
      const page = mountStudio(layout);
      const body = page.querySelector(".print-lab-body");
      expect(getComputedStyle(page).overflowY).toBe("hidden");
      expect(getComputedStyle(body!).minHeight).toBe("0px");
      page.remove();
    }
  });

  it("lets the stacked layout scroll as a page", () => {
    const page = mountStudio("stacked");
    expect(getComputedStyle(page).overflowY).toBe("auto");
  });
});
