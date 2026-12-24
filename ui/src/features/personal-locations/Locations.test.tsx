import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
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

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function withFakeTimers(run: (user: ReturnType<typeof userEvent.setup>) => Promise<void>) {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    await run(userEvent.setup({ advanceTimers: vi.advanceTimersByTime }));
  } finally {
    vi.useRealTimers();
  }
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
  it("ignores an older slow search that resolves after a newer query", async () => {
    await withFakeTimers(async (user) => {
      const slow = deferred<LocationHit[]>();
      api.searchPersonalLocations
        .mockReturnValueOnce(slow.promise)
        .mockResolvedValueOnce([workHit]);
      render(<Locations />);
      await screen.findByText("No saved locations yet.");
      const input = screen.getByLabelText(SEARCH_LABEL);
      await user.type(input, "Riv");
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      await user.type(input, "er");
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      const results = await screen.findByRole("list", { name: "Location search results" });
      expect(results).toHaveTextContent("River City, Iowa");

      await act(async () => slow.resolve([homeHit]));
      expect(screen.getByRole("list", { name: "Location search results" })).not.toHaveTextContent(
        "Texas",
      );
      expect(api.searchPersonalLocations).toHaveBeenNthCalledWith(1, "Riv");
      expect(api.searchPersonalLocations).toHaveBeenNthCalledWith(2, "River");
    });
  });

  it("does not reopen results when a search resolves after the input is cleared", async () => {
    await withFakeTimers(async (user) => {
      const slow = deferred<LocationHit[]>();
      api.searchPersonalLocations.mockReturnValueOnce(slow.promise);
      render(<Locations />);
      await screen.findByText("No saved locations yet.");
      const input = screen.getByLabelText(SEARCH_LABEL);
      await user.type(input, "River");
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      expect(api.searchPersonalLocations).toHaveBeenCalledWith("River");
      await user.clear(input);
      await act(async () => slow.resolve([homeHit]));
      expect(screen.queryByRole("list", { name: "Location search results" })).toBeNull();
      expect(screen.queryByText("Searching…")).toBeNull();
    });
  });

  it("does not reopen results when a newer search resolves after a pick", async () => {
    await withFakeTimers(async (user) => {
      const late = deferred<LocationHit[]>();
      const home = saved(homeHit, "", "30.2700,-97.7400");
      api.searchPersonalLocations.mockResolvedValueOnce([homeHit]).mockReturnValueOnce(late.promise);
      api.addPersonalLocation.mockResolvedValue(view({ activeId: home.id, locations: [home] }));
      render(<Locations />);
      await screen.findByText("No saved locations yet.");
      const input = screen.getByLabelText(SEARCH_LABEL);
      await user.type(input, "River");
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      const pickButton = await screen.findByRole("button", { name: /River City, Texas/ });
      await user.type(input, " C");
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      expect(api.searchPersonalLocations).toHaveBeenLastCalledWith("River C");
      await user.click(pickButton);
      expect(await screen.findByRole("list", { name: "Saved locations" })).toHaveTextContent(
        "River City, Texas",
      );
      expect(input).toHaveValue("");

      await act(async () => late.resolve([workHit]));
      expect(screen.queryByRole("list", { name: "Location search results" })).toBeNull();
    });
  });

  it("keeps the search text, label, and results when saving a pick fails", async () => {
    await withFakeTimers(async (user) => {
      api.searchPersonalLocations.mockResolvedValue([homeHit]);
      api.addPersonalLocation.mockRejectedValue(new Error("Couldn't save the location."));
      render(<Locations />);
      await screen.findByText("No saved locations yet.");
      await user.type(screen.getByLabelText("Optional label"), "Home");
      await user.type(screen.getByLabelText(SEARCH_LABEL), "River");
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      await user.click(await screen.findByRole("button", { name: /River City, Texas/ }));

      expect(await screen.findByText("Couldn't save the location.")).toBeTruthy();
      expect(screen.getByLabelText(SEARCH_LABEL)).toHaveValue("River");
      expect(screen.getByLabelText("Optional label")).toHaveValue("Home");
      expect(screen.getByRole("button", { name: /River City, Texas/ })).toBeEnabled();
      expect(screen.getByText("No saved locations yet.")).toBeTruthy();
    });
  });

  it("shows Searching while a search runs and a no-match line when it finds nothing", async () => {
    await withFakeTimers(async (user) => {
      const pending = deferred<LocationHit[]>();
      api.searchPersonalLocations.mockReturnValueOnce(pending.promise);
      render(<Locations />);
      await screen.findByText("No saved locations yet.");
      await user.type(screen.getByLabelText(SEARCH_LABEL), "Nowhere");
      expect(screen.getByText("Searching…")).toBeTruthy();
      await vi.advanceTimersByTimeAsync(SEARCH_DEBOUNCE_MS);
      expect(screen.getByText("Searching…")).toBeTruthy();
      expect(screen.queryByText("No matching places found.")).toBeNull();

      await act(async () => pending.resolve([]));
      expect(screen.queryByText("Searching…")).toBeNull();
      expect(screen.getByText("No matching places found.")).toBeTruthy();
    });
  });

  it("shows an alert with Try again when the first load fails, then the empty state", async () => {
    api.getPersonalLocations
      .mockRejectedValueOnce(new Error("Backend offline."))
      .mockResolvedValueOnce(view());
    const user = userEvent.setup();
    render(<Locations />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Couldn't load saved locations. Backend offline.");
    expect(screen.queryByText("No saved locations yet.")).toBeNull();

    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("No saved locations yet.")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(api.getPersonalLocations).toHaveBeenCalledTimes(2);
  });
});
