import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PulseWeather as Shape } from "../../api";

const api = vi.hoisted(() => ({
  getPulseWeather: vi.fn<() => Promise<Shape>>(),
  setPulseWeatherEnabled: vi.fn<(enabled: boolean) => Promise<Shape>>(),
  setPulseWeatherUnits: vi.fn<(units: string) => Promise<Shape>>(),
}));

vi.mock("../../api", () => api);

import {
  PulseWeather,
  WEATHER_OPEN_PERSONAL,
  WEATHER_TITLE,
  WEATHER_UNSET,
} from "./PulseWeather";

function shape(over: Partial<Shape> = {}): Shape {
  return {
    enabled: true,
    units: "fahrenheit",
    query: "",
    place: null,
    note: WEATHER_UNSET,
    ...over,
  };
}

describe("PulseWeather", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
  });

  it("points an unset place at Personal and keeps the toggle and units", async () => {
    api.getPulseWeather.mockResolvedValue(shape());
    const onOpenPersonal = vi.fn();
    render(<PulseWeather onOpenPersonal={onOpenPersonal} />);
    expect(await screen.findByRole("group", { name: WEATHER_TITLE })).toBeTruthy();
    expect(screen.getByRole("status")).toHaveTextContent(WEATHER_UNSET);
    expect(screen.queryByLabelText("City or ZIP")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: WEATHER_OPEN_PERSONAL }));
    expect(onOpenPersonal).toHaveBeenCalled();
    expect(screen.getByText("Show forecast and alerts on Pulse")).toBeTruthy();
    expect(screen.getByLabelText("Units")).toBeTruthy();
  });

  it("shows the active Personal location", async () => {
    api.getPulseWeather.mockResolvedValue(
      shape({
        query: "Home",
        place: { label: "Home", lat: 30.27, lon: -97.74, countryCode: "US" },
        note: "",
      }),
    );
    render(<PulseWeather onOpenPersonal={() => {}} />);
    expect(await screen.findByText("Home")).toBeTruthy();
  });
});
