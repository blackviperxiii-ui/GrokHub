import "@testing-library/jest-dom/vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PulseWeather as Shape } from "../../api";

const api = vi.hoisted(() => ({
  getPulseWeather: vi.fn<() => Promise<Shape>>(),
  setPulseWeatherEnabled: vi.fn<(enabled: boolean) => Promise<Shape>>(),
  setPulseWeatherUnits: vi.fn<(units: string) => Promise<Shape>>(),
  setPulseWeatherPlace: vi.fn<(query: string) => Promise<Shape>>(),
}));

vi.mock("../../api", () => api);

import { PulseWeather, WEATHER_TITLE, WEATHER_UNSET } from "./PulseWeather";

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

  it("shows the unset note and saves a city", async () => {
    api.getPulseWeather.mockResolvedValue(shape());
    api.setPulseWeatherPlace.mockResolvedValue(
      shape({
        query: "78701",
        place: { label: "River City, Texas", lat: 30.27, lon: -97.74, countryCode: "US" },
        note: "",
      }),
    );
    render(<PulseWeather />);
    expect(await screen.findByRole("group", { name: WEATHER_TITLE })).toBeTruthy();
    expect(screen.getByRole("status")).toHaveTextContent(WEATHER_UNSET);
    const input = screen.getByLabelText("City or ZIP");
    await userEvent.type(input, "78701");
    await userEvent.tab();
    expect(api.setPulseWeatherPlace).toHaveBeenCalledWith("78701");
    expect(await screen.findByText("River City, Texas")).toBeTruthy();
  });
});
