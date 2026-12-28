import { afterEach, beforeEach, describe, expect, it } from "vitest";
import stylesCss from "./styles.css?raw";
import printLabCss from "./features/print-lab/PrintLab.css?raw";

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
  sheet.textContent = `${stylesCss}\n${printLabCss}`;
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

  it("makes a new, unlisted PageShell a bounded scroll owner", () => {
    const css = getComputedStyle(mountShell("future-page"));
    expect(css.overflowY).toBe("auto");
    expect(css.minHeight).toBe("0px");
    expect(css.scrollbarGutter).toBe("stable");
  });

  it.each(["chat-frame", "settings-page", "library", "mods"])(
    "leaves %s scrolling to its inner panes",
    (classes) => {
      const css = getComputedStyle(mountShell(classes));
      expect(css.overflow).toBe("hidden");
      expect(css.minHeight).toBe("0px");
    },
  );

  it("gives Print Lab a bottom gutter and lets its content grow", () => {
    const shell = mountShell("print-lab");
    const body = document.createElement("div");
    body.className = "print-lab-body";
    shell.appendChild(body);
    expect(getComputedStyle(shell).paddingBottom).toBe("24px");
    expect(getComputedStyle(body).flexShrink).toBe("0");
  });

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
