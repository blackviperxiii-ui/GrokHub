import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PersonalityPage } from "../../api";

const PAGE: PersonalityPage = {
  current: "nyx",
  presets: [],
  problems: [],
  explicit: true,
  ageCheck: false,
  heat: "spicy",
  dynamicChat: false,
};

vi.mock("../../api", () => ({ getPersonalities: () => Promise.resolve(PAGE) }));
vi.mock("../../nyx", () => ({
  clipUrls: () => null,
  useNyxTiles: () => ({ nyx: { url: "nyx.jpg", path: "brand/nyx-hanging-out.jpg" } }),
}));

import { PERSONALITY_NOTE, Personality } from "../../Personality";
import stylesCss from "../../styles.css?raw";
import settingsCss from "./Settings.css?raw";

// jsdom resolves the cascade but does no layout. e2e/personality-layout.mjs measures real boxes.

let style: HTMLStyleElement;

beforeEach(() => {
  style = document.createElement("style");
  style.textContent = `${stylesCss}\n${settingsCss}`;
  document.head.appendChild(style);
});

afterEach(() => style.remove());

describe("Personality layout", () => {
  it("puts Nyx's portrait beside her details and centers the cards", async () => {
    const { container } = render(
      <div className="page-shell settings-page">
        <div className="settings-pane">
          <header className="settings-head" />
          <section className="settings">
            <Personality onOpenSoul={() => undefined} />
          </section>
        </div>
      </div>,
    );
    await screen.findByRole("group", { name: "Heat" });
    const css = (selector: string) => getComputedStyle(container.querySelector(selector)!);

    expect(css(".persona-overview").flexDirection).toBe("row");
    expect(css(".persona-overview").flexWrap).toBe("wrap");
    expect(css(".persona-thumb").aspectRatio).toBe("1 / 1");

    const about = container.querySelector(".persona-about");
    expect(about).toContainElement(screen.getByText(PERSONALITY_NOTE));
    expect(about).toContainElement(screen.getByRole("button", { name: "How Nyx responds" }));
    expect(css(".persona-about").minWidth).toBe("0px");

    expect(css(".settings-cards").maxWidth).toBe("none");
    expect(css(".settings").paddingInline).toBe("max(0px, 50% - 800px)");
    expect(css(".settings-head").paddingInline).toBe("max(0px, 50% - 800px)");
  });
});
