import "@testing-library/jest-dom/vitest";
import { render, screen, within, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Heat, PersonalityPage, Preset } from "./api";

const api = vi.hoisted(() => ({
  getPersonalities: vi.fn<() => Promise<PersonalityPage>>(),
  setExplicitPersonalities: vi.fn<(on: boolean) => Promise<PersonalityPage>>(),
  confirmAdult: vi.fn<() => Promise<PersonalityPage>>(),
  setQuipHeat: vi.fn<(heat: Heat) => Promise<PersonalityPage>>(),
  setPersonality: vi.fn(), duplicatePersonality: vi.fn(), setDynamicChat: vi.fn(),
  savePersonality: vi.fn(), deletePersonality: vi.fn(),
}));
vi.mock("./api", () => api);
vi.mock("./nyx", () => ({ useNyxTiles: () => ({}) }));

import { ADULTS_ONLY, ADULTS_ONLY_HINT, AGE_CHECK, AGE_CHANGES, AGE_NO, AGE_YES, HEAT_HINT, PERSONALITY_NOTE, Personality, RUN_GET_TO_KNOW } from "./Personality";
import { OPEN_EVENT } from "./onboardApi";

const NYX: Preset = {
  id: "nyx", name: "Nyx", description: "Warm, brief and honest.", sample: "", toneRules: "",
  emoji: "light", verbosity: "normal", explicit: false, custom: false,
};
const page = (over: Partial<PersonalityPage> = {}): PersonalityPage => ({
  current: "nyx", presets: [NYX], problems: [], explicit: false, ageCheck: false,
  heat: "clean", dynamicChat: false, ...over,
});

describe("Personality", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    api.getPersonalities.mockResolvedValue(page());
  });

  it("shows one Nyx overview, even if a legacy response contains other presets", async () => {
    api.getPersonalities.mockResolvedValue(page({
      current: "retired", dynamicChat: true, presets: [NYX, { ...NYX, id: "retired", name: "Retired preset", custom: true }],
    }));
    render(<Personality />);
    expect(screen.getByText(PERSONALITY_NOTE)).toBeVisible();
    expect(await screen.findByText(NYX.description)).toBeVisible();
    expect(screen.getByRole("heading", { name: "Nyx" })).toBeVisible();
    expect(screen.queryByText("Retired preset")).toBeNull();
    expect(screen.queryByRole("switch", { name: /Dynamic chat/ })).toBeNull();
    for (const name of ["Use", "Duplicate", "Edit", "Delete"]) {
      expect(screen.queryByRole("button", { name })).toBeNull();
    }
    expect(api.setPersonality).not.toHaveBeenCalled();
    expect(api.setDynamicChat).not.toHaveBeenCalled();
  });

  it("opens the existing SOUL and Growth destinations", async () => {
    const onOpenSoul = vi.fn();
    const onOpenGrowth = vi.fn();
    render(<Personality onOpenSoul={onOpenSoul} onOpenGrowth={onOpenGrowth} />);
    await userEvent.click(screen.getByRole("button", { name: "How Nyx responds" }));
    await userEvent.click(screen.getByRole("button", { name: "What Nyx Learned & Growth" }));
    expect(onOpenSoul).toHaveBeenCalledOnce();
    expect(onOpenGrowth).toHaveBeenCalledOnce();
  });

  it("runs Get to know you again with a plain open event", async () => {
    const opened = vi.fn<(event: Event) => void>();
    window.addEventListener(OPEN_EVENT, opened);
    render(<Personality getToKnowYou />);
    await userEvent.click(screen.getByRole("button", { name: RUN_GET_TO_KNOW }));
    window.removeEventListener(OPEN_EVENT, opened);
    expect(opened).toHaveBeenCalledOnce();
    expect((opened.mock.calls[0][0] as CustomEvent).detail).toBeUndefined();
  });

  it("offers no Get to know you button where it can't open", () => {
    render(<Personality />);
    expect(screen.queryByRole("button", { name: RUN_GET_TO_KNOW })).toBeNull();
  });

  it("keeps Adults-only off until the explicit age answer succeeds", async () => {
    api.setExplicitPersonalities.mockResolvedValue(page({ ageCheck: true }));
    api.confirmAdult.mockResolvedValue(page({ explicit: true }));
    render(<Personality />);
    const toggle = await screen.findByRole("switch", { name: ADULTS_ONLY });
    expect(screen.getByText(ADULTS_ONLY_HINT)).toBeVisible();
    expect(toggle).toHaveAttribute("aria-checked", "false");
    await userEvent.click(toggle);
    expect(api.setExplicitPersonalities).toHaveBeenCalledWith(true);
    const check = within(await screen.findByRole("group", { name: "Age check" }));
    expect(check.getByText(AGE_CHECK)).toBeVisible();
    expect(check.getByText(AGE_CHANGES)).toBeVisible();
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByRole("group", { name: "Heat" })).toBeNull();
    await userEvent.click(check.getByRole("button", { name: AGE_YES }));
    expect(api.confirmAdult).toHaveBeenCalledOnce();
    expect(await screen.findByRole("status")).toHaveTextContent("Adults-only on.");
    expect(toggle).toHaveAttribute("aria-checked", "true");
    expect(screen.getByRole("group", { name: "Heat" })).toBeVisible();
  });

  it("keeps age confirmation cancellable and retryable without enabling it", async () => {
    api.setExplicitPersonalities.mockResolvedValue(page({ ageCheck: true }));
    api.confirmAdult.mockRejectedValue(new Error("Disk write failed"));
    render(<Personality />);
    const toggle = await screen.findByRole("switch", { name: ADULTS_ONLY });
    await userEvent.click(toggle);
    await userEvent.click(await screen.findByRole("button", { name: AGE_NO }));
    expect(api.confirmAdult).not.toHaveBeenCalled();
    expect(toggle).toHaveAttribute("aria-checked", "false");
    await userEvent.click(toggle);
    await userEvent.click(await screen.findByRole("button", { name: AGE_YES }));
    expect(await screen.findByRole("status")).toHaveTextContent("Disk write failed");
    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(screen.getByRole("button", { name: AGE_YES })).toBeEnabled();
  });

  it("an already confirmed profile can enable Adults-only, adjust Heat, and turn it off", async () => {
    api.setExplicitPersonalities.mockResolvedValueOnce(page({ explicit: true })).mockResolvedValueOnce(page());
    api.setQuipHeat.mockResolvedValue(page({ explicit: true, heat: "spicy" }));
    render(<Personality />);
    const toggle = await screen.findByRole("switch", { name: ADULTS_ONLY });
    await userEvent.click(toggle);
    const heat = within(await screen.findByRole("group", { name: "Heat" }));
    expect(heat.getByText(HEAT_HINT)).toBeVisible();
    expect(heat.getByRole("radio", { name: "Cheeky" })).toBeChecked();
    await userEvent.click(heat.getByRole("radio", { name: "Spicy" }));
    expect(api.setQuipHeat).toHaveBeenCalledWith("spicy");
    await waitFor(() => expect(heat.getByRole("radio", { name: "Spicy" })).toBeChecked());
    await userEvent.click(toggle);
    expect(api.setExplicitPersonalities).toHaveBeenLastCalledWith(false);
    expect(screen.queryByRole("group", { name: "Heat" })).toBeNull();
    expect(api.confirmAdult).not.toHaveBeenCalled();
  });

  it("offers a retry after failed initial load and never sends a settings change", async () => {
    api.getPersonalities.mockRejectedValueOnce(new Error("Read failed"));
    render(<Personality />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Read failed");
    expect(screen.queryByRole("switch", { name: ADULTS_ONLY })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("switch", { name: ADULTS_ONLY })).toBeVisible();
    expect(api.setExplicitPersonalities).not.toHaveBeenCalled();
  });
});
