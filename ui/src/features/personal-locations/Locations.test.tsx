import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { LocationHit, PersonalLocations, SavedLocation } from "./api";

const api = vi.hoisted(() => ({
  getPersonalLocations: vi.fn<() => Promise<PersonalLocations>>(),
  searchPersonalLocations: vi.fn<(query: string) => Promise<LocationHit[]>>(),
  addPersonalLocation: vi.fn<(hit: LocationHit, label: string) => Promise<PersonalLocations>>(),
  setActivePersonalLocation: vi.fn<(id: string) => Promise<PersonalLocations>>(),
  removePersonalLocation: vi.fn<(id: string) => Promise<PersonalLocations>>(),
}));

vi.mock("./api", () => api);

import { Locations, SEARCH_DEBOUNCE_MS, SEARCH_LABEL } from "./Locations";

const homeHit: LocationHit = {
  city: "River City",
  region: "Texas",
  country: "United States",
  countryCode: "US",
  lat: 30.27,
  lon: -97.74,
  timezone: "America/Chicago",
};

const workHit: LocationHit = {
  city: "River City",
  region: "Iowa",
  country: "United States",
  countryCode: "US",
  lat: 41.01,
  lon: -91.66,
  timezone: "America/Chicago",
};

function saved(hit: LocationHit, label: string, id: string): SavedLocation {
  return { id, label, ...hit };
}

function view(over: Partial<PersonalLocations> = {}): PersonalLocations {
  return { activeId: null, locations: [], ...over };
}

describe("Locations", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.getPersonalLocations.mockResolvedValue(view());
  });

  it("debounces search and lists city, region, country, coords, and timezone", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.searchPersonalLocations.mockResolvedValue([homeHit, workHit]);
      const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
      render(<Locations />);
      await screen.findByRole("region", { name: "Locations" });
      await user.type(screen.getByLabelText(SEARCH_LABEL), "River City");
      expect(api.searchPersonalLocations).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      await waitFor(() => expect(api.searchPersonalLocations).toHaveBeenCalledWith("River City"));
      const results = await screen.findByRole("list", { name: "Location search results" });
      expect(results).toHaveTextContent("River City, Texas, United States");
      expect(results).toHaveTextContent("30.2700, -97.7400");
      expect(results).toHaveTextContent("America/Chicago");
      expect(results).toHaveTextContent("River City, Iowa, United States");
    } finally {
      vi.useRealTimers();
    }
  });

  it("adds several locations, switches the active one, and removes one", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const home = saved(homeHit, "Home", "30.2700,-97.7400");
      const work = saved(workHit, "Work", "41.0100,-91.6600");
      api.searchPersonalLocations.mockResolvedValue([homeHit]);
      api.addPersonalLocation
        .mockResolvedValueOnce(view({ activeId: home.id, locations: [home] }))
        .mockResolvedValueOnce(view({ activeId: work.id, locations: [home, work] }));
      api.setActivePersonalLocation.mockResolvedValue(
        view({ activeId: home.id, locations: [home, work] }),
      );
      api.removePersonalLocation.mockResolvedValue(view({ activeId: work.id, locations: [work] }));
      const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
      render(<Locations />);
      await screen.findByRole("region", { name: "Locations" });

      await user.type(screen.getByLabelText("Optional label"), "Home");
      await user.type(screen.getByLabelText(SEARCH_LABEL), "River");
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      await user.click(await screen.findByRole("button", { name: /River City, Texas/ }));
      expect(api.addPersonalLocation).toHaveBeenCalledWith(homeHit, "Home");
      expect(await screen.findByText("Home")).toBeTruthy();

      api.searchPersonalLocations.mockResolvedValue([workHit]);
      await user.type(screen.getByLabelText("Optional label"), "Work");
      await user.type(screen.getByLabelText(SEARCH_LABEL), "River");
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      await user.click(await screen.findByRole("button", { name: /River City, Iowa/ }));
      expect(api.addPersonalLocation).toHaveBeenLastCalledWith(workHit, "Work");
      expect(await screen.findByRole("list", { name: "Saved locations" })).toHaveTextContent("Work");

      await user.click(screen.getByRole("button", { name: "Use this" }));
      expect(api.setActivePersonalLocation).toHaveBeenCalledWith(home.id);

      await user.click(screen.getAllByRole("button", { name: "Remove" })[0]);
      expect(api.removePersonalLocation).toHaveBeenCalled();
      expect(await screen.findByRole("list", { name: "Saved locations" })).not.toHaveTextContent("Home");
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows a migrated Pulse Weather place as the active saved location", async () => {
    const migrated = saved(homeHit, "", "30.2700,-97.7400");
    api.getPersonalLocations.mockResolvedValue(
      view({ activeId: migrated.id, locations: [migrated] }),
    );
    render(<Locations />);
    const list = await screen.findByRole("list", { name: "Saved locations" });
    expect(list).toHaveTextContent("River City, Texas");
    expect(list).toHaveTextContent("Active");
    expect(screen.queryByRole("button", { name: "Use this" })).toBeNull();
  });
});
