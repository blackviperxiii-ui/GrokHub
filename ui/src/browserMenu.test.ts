import { afterEach, describe, expect, it } from "vitest";
import { hideBrowserMenu, wantsBrowserMenu } from "./browserMenu";

describe("browser right-click menu", () => {
  afterEach(() => {
    document.body.innerHTML = "";
  });

  it("is kept in text fields and on selected text, and hidden on empty space", () => {
    document.body.innerHTML =
      '<main><p id="text">Hello</p><input id="field"><div contenteditable="true"><b id="rich">x</b></div></main>';
    const at = (id: string) => document.getElementById(id);
    expect(wantsBrowserMenu(at("field"), "")).toBe(true);
    expect(wantsBrowserMenu(at("rich"), "")).toBe(true);
    expect(wantsBrowserMenu(at("text"), "Hello")).toBe(true);
    expect(wantsBrowserMenu(at("text"), "")).toBe(false);
    expect(wantsBrowserMenu(document.body, "  ")).toBe(false);
  });

  it("cancels the event on empty space only", () => {
    hideBrowserMenu(document);
    document.body.innerHTML = '<main id="space"></main><textarea id="note"></textarea>';
    const fire = (id: string) => {
      const event = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
      document.getElementById(id)?.dispatchEvent(event);
      return event.defaultPrevented;
    };
    expect(fire("space")).toBe(true);
    expect(fire("note")).toBe(false);
  });
});
