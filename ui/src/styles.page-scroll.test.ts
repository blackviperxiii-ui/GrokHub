import { afterEach, beforeEach, describe, expect, it } from "vitest";
import stylesCss from "./styles.css?raw";

let sheet: HTMLStyleElement;

/** A page shell inside the window frame, as App mounts it. */
function mountShell(classes: string): HTMLElement {
  const shell = document.createElement("section");
  shell.className = `${classes} page-shell`;
  document.body.appendChild(shell);
  return shell;
}

beforeEach(() => {
  sheet = document.createElement("style");
  sheet.textContent = stylesCss;
  document.head.appendChild(sheet);
});

afterEach(() => {
  sheet.remove();
  document.body.replaceChildren();
});

describe("page scrolling", () => {
  // The window frame clips overflow, so a page that is not a scroll box
  // hides everything past the bottom edge.
  it.each(["labs marketplace", "print-lab", "skills", "connectors", "memory", "devices fleet", "updates-page", "objectives", "journal", "history"])(
    "scrolls the %s page",
    (classes) => {
      expect(getComputedStyle(mountShell(classes)).overflowY).toBe("auto");
    },
  );

  it.each(["skills", "connectors"])("leaves scrolling to the Marketplace when it holds the %s page", (classes) => {
    const market = mountShell("labs marketplace");
    const inner = mountShell(classes);
    market.appendChild(inner);
    expect(getComputedStyle(inner).overflowY).toBe("visible");
    expect(getComputedStyle(market).overflowY).toBe("auto");
  });

  it("scrolls the Library's creations and artifacts lists", () => {
    const list = document.createElement("div");
    list.className = "library-creations";
    mountShell("library").appendChild(list);
    expect(getComputedStyle(list).overflowY).toBe("auto");
  });
});
