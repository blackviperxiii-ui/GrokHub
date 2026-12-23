import { useCallback, useEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import {
  addPersonalLocation,
  getPersonalLocations,
  removePersonalLocation,
  searchPersonalLocations,
  setActivePersonalLocation,
  type LocationHit,
  type PersonalLocations,
  type SavedLocation,
} from "./api";
import "./locations.css";

export const LOCATIONS_TITLE = "Locations";
export const SEARCH_DEBOUNCE_MS = 300;
export const SEARCH_LABEL = "Search city, ZIP, or address";
export const LABEL_FIELD = "Optional label";

function hitLine(hit: LocationHit): string {
  const region = hit.region ? `, ${hit.region}` : "";
  const country = hit.country ? `, ${hit.country}` : "";
  return `${hit.city}${region}${country}`;
}

function savedTitle(row: SavedLocation): string {
  if ((row.label ?? "").trim()) return row.label;
  const region = row.region ? `, ${row.region}` : "";
  return `${row.city}${region}`;
}

function coords(lat: number, lon: number): string {
  return `${lat.toFixed(4)}, ${lon.toFixed(4)}`;
}

type SearchState = "idle" | "searching" | "done";

/** Personal tab: search-to-fill saved locations, one active. */
export function Locations() {
  const [view, setView] = useState<PersonalLocations | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [label, setLabel] = useState("");
  const [hits, setHits] = useState<LocationHit[]>([]);
  const [search, setSearch] = useState<SearchState>("idle");
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const alive = useRef(true);
  const searchSeq = useRef(0);
  const searchTimer = useRef<number | undefined>(undefined);
  const saving = useRef(false);

  const load = useCallback(() => {
    getPersonalLocations().then(
      (next) => {
        if (alive.current) setView(next);
      },
      (err) => {
        if (alive.current) setLoadError(errorText(err));
      },
    );
  }, []);

  useEffect(() => {
    alive.current = true;
    load();
    return () => {
      alive.current = false;
      searchSeq.current += 1;
      window.clearTimeout(searchTimer.current);
    };
  }, [load]);

  function retryLoad() {
    setLoadError(null);
    load();
  }

  function changeQuery(next: string) {
    setQuery(next);
    const seq = ++searchSeq.current;
    window.clearTimeout(searchTimer.current);
    const trimmed = next.trim();
    if (trimmed.length < 2) {
      setHits([]);
      setSearch("idle");
      return;
    }
    setSearch("searching");
    searchTimer.current = window.setTimeout(() => {
      searchPersonalLocations(trimmed).then(
        (found) => {
          if (seq !== searchSeq.current) return;
          setHits(found);
          setSearch("done");
        },
        (err) => {
          if (seq !== searchSeq.current) return;
          setNote(errorText(err));
          setSearch("idle");
        },
      );
    }, SEARCH_DEBOUNCE_MS);
  }

  async function save(change: () => Promise<PersonalLocations>): Promise<boolean> {
    if (saving.current) return false;
    saving.current = true;
    setBusy(true);
    setNote(null);
    try {
      const next = await change();
      if (alive.current) setView(next);
      return true;
    } catch (err) {
      if (alive.current) setNote(errorText(err));
      return false;
    } finally {
      saving.current = false;
      if (alive.current) setBusy(false);
    }
  }

  async function pick(hit: LocationHit) {
    if (!(await save(() => addPersonalLocation(hit, label))) || !alive.current) return;
    changeQuery("");
    setLabel("");
  }

  return (
    <section className="personal-locations" aria-label={LOCATIONS_TITLE}>
      <h2>{LOCATIONS_TITLE}</h2>
      <p className="note">
        Saved places Pulse Weather and other location tools use. Search, pick a match, and switch the
        active one.
      </p>
      <label className="personal-locations-search">
        {SEARCH_LABEL}
        <input
          value={query}
          disabled={busy}
          onChange={(e) => changeQuery(e.target.value)}
          autoComplete="off"
        />
      </label>
      <label>
        {LABEL_FIELD}
        <input
          value={label}
          disabled={busy}
          placeholder="Home, Work, Travel"
          onChange={(e) => setLabel(e.target.value)}
        />
      </label>
      {search === "searching" && <p className="note">Searching…</p>}
      {search === "done" && hits.length === 0 && (
        <p className="note">No matching places found.</p>
      )}
      {hits.length > 0 && (
        <ul className="personal-locations-hits" aria-label="Location search results">
          {hits.map((hit) => (
            <li key={`${hit.lat},${hit.lon},${hit.city}`}>
              <button type="button" disabled={busy} onClick={() => void pick(hit)}>
                <span>{hitLine(hit)}</span>
                <span className="note">
                  {coords(hit.lat, hit.lon)}
                  {hit.timezone ? ` · ${hit.timezone}` : ""}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
      {loadError && (
        <div className="personal-locations-load-error" role="alert">
          <p className="note warn">Couldn't load saved locations. {loadError}</p>
          <button type="button" onClick={retryLoad}>
            Try again
          </button>
        </div>
      )}
      {!view && !loadError && <p className="note">Loading saved locations…</p>}
      {view && view.locations.length === 0 && <p className="note">No saved locations yet.</p>}
      {view && view.locations.length > 0 && (
        <ul className="personal-locations-saved" aria-label="Saved locations">
          {view.locations.map((row) => {
            const active = view.activeId === row.id;
            return (
              <li key={row.id} aria-label={savedTitle(row)}>
                <div>
                  <strong>{savedTitle(row)}</strong>
                  {active && <span className="personal-locations-active">Active</span>}
                  <p className="note">
                    {hitLine({
                      city: row.city,
                      region: row.region,
                      country: row.country,
                      countryCode: row.countryCode,
                      lat: row.lat,
                      lon: row.lon,
                      timezone: row.timezone,
                    })}
                    {` · ${coords(row.lat, row.lon)}`}
                    {row.timezone ? ` · ${row.timezone}` : ""}
                  </p>
                </div>
                <div className="personal-locations-actions">
                  {!active && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void save(() => setActivePersonalLocation(row.id))}
                    >
                      Use this
                    </button>
                  )}
                  <button
                    type="button"
                    className="quiet"
                    disabled={busy}
                    onClick={() => void save(() => removePersonalLocation(row.id))}
                  >
                    Remove
                  </button>
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
    </section>
  );
}
