import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ActivityDensityPicker, ACTIVITY_DENSITY_EVENT } from "./ActivityDensityPicker";
import { ACTIVITY_DENSITY_MODES } from "./density";

describe("ActivityDensityPicker", () => {
  it("offers exactly the four modes and starts on Show all", () => {
    render(<ActivityDensityPicker mode="all" onMode={() => {}} />);
    const select = screen.getByRole("combobox", { name: "Activity log" });
    expect(within(select).getAllByRole("option").map((o) => o.textContent)).toEqual(
      ACTIVITY_DENSITY_MODES.map((m) => m.label),
    );
    expect(select).toHaveValue("all");
  });

  it("reports the pick and fires the shell event", async () => {
    const onMode = vi.fn();
    const heard: string[] = [];
    const onEvent = (e: Event) => heard.push((e as CustomEvent<string>).detail);
    window.addEventListener(ACTIVITY_DENSITY_EVENT, onEvent);
    try {
      render(<ActivityDensityPicker mode="all" onMode={onMode} />);
      await userEvent.selectOptions(screen.getByRole("combobox", { name: "Activity log" }), "Zen");
      expect(onMode).toHaveBeenCalledWith("zen");
      expect(heard).toEqual(["zen"]);
    } finally {
      window.removeEventListener(ACTIVITY_DENSITY_EVENT, onEvent);
    }
  });
});
