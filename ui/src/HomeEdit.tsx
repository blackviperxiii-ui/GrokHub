import { useEffect, useEffectEvent, useId, useRef, useState } from "react";
import { homeCatalog, setHomeLayout, type HomeCatalog, type HomePick, type SlotSize } from "./api";
import { dialogOpen } from "./chatKeys";
import { errorText } from "./errorText";
import "./features/home-tiles/home-edit.css";

/** The Big tile's empty choice, shown only after its module moved to another slot. */
export const PICK_BIG = "Pick a big tile";

/** The seven slots, in the order Home draws them. */
export const SLOTS: { key: string; label: string; size: SlotSize }[] = [
  { key: "large", label: "Big tile", size: "large" },
  { key: "medium-0", label: "Middle tile 1", size: "medium" },
  { key: "medium-1", label: "Middle tile 2", size: "medium" },
  { key: "small-0", label: "Small tile 1", size: "small" },
  { key: "small-1", label: "Small tile 2", size: "small" },
  { key: "small-2", label: "Small tile 3", size: "small" },
  { key: "small-3", label: "Small tile 4", size: "small" },
];

function read(pick: HomePick, key: string): string {
  if (key === "large") return pick.large;
  const [kind, i] = key.split("-");
  return (kind === "medium" ? pick.medium[Number(i)] : pick.small[Number(i)]) ?? "";
}

/** `pick` with `id` in slot `key`, taken out of any other slot it was in. */
export function place(pick: HomePick, key: string, id: string): HomePick {
  const medium = [0, 1].map((i) => pick.medium[i] ?? "");
  const small = [0, 1, 2, 3].map((i) => pick.small[i] ?? null);
  if (id) {
    medium.forEach((m, i) => m === id && (medium[i] = ""));
    small.forEach((m, i) => m === id && (small[i] = null));
  }
  let large = pick.large === id && key !== "large" ? "" : pick.large;
  const [kind, i] = key.split("-");
  if (key === "large") large = id;
  else if (kind === "medium") medium[Number(i)] = id;
  else small[Number(i)] = id || null;
  return { preset: "custom", large, medium, small };
}

/** Swap two slots when both modules fit their new sizes. The Big tile always keeps a module. */
export function swapSlots(pick: HomePick, from: string, to: string, modules: HomeCatalog["modules"]): HomePick | null {
  const a = SLOTS.find((s) => s.key === from);
  const b = SLOTS.find((s) => s.key === to);
  if (!a || !b || from === to) return null;
  const moving = read(pick, from);
  const other = read(pick, to);
  if (!moving) return null;
  const fits = (id: string, size: SlotSize) => modules.some((m) => m.id === id && m.sizes.includes(size));
  if (!fits(moving, b.size)) return null;
  if (other ? !fits(other, a.size) : a.size === "large") return null;
  const next: HomePick = {
    preset: "custom",
    large: pick.large,
    medium: [0, 1].map((i) => pick.medium[i] ?? ""),
    small: [0, 1, 2, 3].map((i) => pick.small[i] ?? null),
  };
  const write = (key: string, id: string) => {
    const [kind, i] = key.split("-");
    if (key === "large") next.large = id;
    else if (kind === "medium") next.medium[Number(i)] = id;
    else next.small[Number(i)] = id || null;
  };
  write(from, other);
  write(to, moving);
  return next;
}

/** Edit Home: start from a preset, then pick what each slot shows. */
export function HomeEdit({ onDone }: { onDone: (saved: boolean) => void }) {
  const [cat, setCat] = useState<HomeCatalog | null>(null);
  const [pick, setPick] = useState<HomePick | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [saving, setSaving] = useState(false);
  const [dragging, setDragging] = useState<string | null>(null);
  const [over, setOver] = useState<string | null>(null);
  const [moved, setMoved] = useState("");
  const dragRef = useRef<string | null>(null);
  const ids = useId();
  const panelRef = useRef<HTMLElement>(null);
  const cancelOnEscape = useEffectEvent(() => onDone(false));

  useEffect(() => {
    panelRef.current?.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    if (!cat && !note) return;
    if (document.activeElement !== panelRef.current) return;
    panelRef.current?.querySelector<HTMLElement>("button, select, input")?.focus({ preventScroll: true });
  }, [cat, note]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || dialogOpen()) return;
      const el = panelRef.current;
      if (!el || el.closest("[hidden]") || !el.contains(document.activeElement)) return;
      event.preventDefault();
      cancelOnEscape();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // Runs each time the editor shows. A pick changed here and not saved stays;
  // untouched, it takes the saved layout.
  const refresh = useEffectEvent((c: HomeCatalog) => {
    if (!cat) setNote(null);
    setCat(c);
    if (!pick || pick === cat?.current) setPick(c.current);
  });
  useEffect(() => {
    let active = true;
    homeCatalog().then(
      (c) => {
        if (!active) return;
        if (!c || !c.current || !Array.isArray(c.modules) || !Array.isArray(c.presets)) {
          setNote("Couldn't load the Home tiles.");
          return;
        }
        refresh(c);
      },
      (err) => { if (active) setNote(errorText(err, "Couldn't load the Home tiles.")); },
    );
    return () => { active = false; };
  }, [attempt]);

  async function save(layout: HomePick | null = pick) {
    if (!layout || saving) return;
    setSaving(true);
    try {
      await setHomeLayout(layout);
      onDone(true);
    } catch (err) {
      setNote(errorText(err));
      setSaving(false);
    }
  }

  function endDrag() {
    dragRef.current = null;
    setDragging(null);
    setOver(null);
  }

  function drop(to: string) {
    const from = dragRef.current;
    endDrag();
    if (!from || from === to || !pick || !cat || saving) return;
    const next = swapSlots(pick, from, to, cat.modules);
    if (!next) {
      setNote("Those tiles can't swap places. Each tile has to fit its new size, and the Big tile can't be empty.");
      return;
    }
    setNote(null);
    setPick(next);
    const name = (id: string) => cat.modules.find((m) => m.id === id)?.name ?? id;
    setMoved(`${name(read(pick, from))} moved to ${SLOTS.find((s) => s.key === to)?.label ?? to}. Save to keep this order.`);
  }

  return (
    <section ref={panelRef} className="home-edit" aria-label="Edit Home" tabIndex={-1}>
      <h3>Edit Home</h3>
      {note && (
        <p className="note status--error" role={cat ? "status" : "alert"}>
          {note}
        </p>
      )}
      {!cat && note && (
        <div className="home-edit-actions">
          <button type="button" className="primary" onClick={() => {
            panelRef.current?.focus({ preventScroll: true });
            setNote(null);
            setAttempt((n) => n + 1);
          }}>
            Try again
          </button>
          <button type="button" className="quiet" onClick={() => onDone(false)}>Cancel</button>
        </div>
      )}
      {!cat && !note && <p className="empty">Loading…</p>}
      {cat && pick && (
        <>
          <div className="home-edit-presets" role="group" aria-label="Start from">
            {cat.presets.map((p) => (
              <button
                key={p.id}
                type="button"
                aria-pressed={pick.preset === p.id}
                disabled={saving}
                onClick={() => setPick({ ...p.pick, preset: p.id })}
              >
                {p.label}
              </button>
            ))}
          </div>
          <p className="home-muted">
            Drag a tile by its handle onto another slot to swap them, or focus the handle and use the arrow keys. Save keeps the new order.
          </p>
          <span className="sr-only" aria-live="polite">{moved}</span>
          {SLOTS.map((slot, index) => {
            const fits = cat.modules.filter((m) => m.sizes.includes(slot.size));
            const now = read(pick, slot.key);
            const current = cat.modules.find((m) => m.id === now);
            const purpose = current?.purpose;
            const canDrop = dragging !== null && swapSlots(pick, dragging, slot.key, cat.modules) !== null;
            return (
              <div
                key={slot.key}
                className={`home-edit-slot${dragging === slot.key ? " dragging" : ""}${over === slot.key && canDrop ? " drop-target" : ""}`}
                data-slot={slot.key}
                onDragOver={(e) => {
                  if (!dragRef.current || saving) return;
                  e.preventDefault();
                  // Accept the drop even when the tiles can't swap, so drop() can explain why.
                  e.dataTransfer.dropEffect = "move";
                  if (over !== slot.key) setOver(slot.key);
                }}
                onDragLeave={(e) => {
                  if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
                    setOver((o) => (o === slot.key ? null : o));
                  }
                }}
                onDrop={(e) => {
                  if (!dragRef.current) return;
                  e.preventDefault();
                  drop(slot.key);
                }}
              >
                {now ? (
                  <button
                    id={`${ids}-drag-${slot.key}`}
                    type="button"
                    className="home-edit-drag"
                    draggable={!saving}
                    disabled={saving}
                    aria-label={`Move ${current?.name ?? now} from ${slot.label}`}
                    title="Drag onto another slot, or use the arrow keys"
                    onDragStart={(e) => {
                      dragRef.current = slot.key;
                      setDragging(slot.key);
                      e.dataTransfer.effectAllowed = "move";
                      e.dataTransfer.setData("text/plain", slot.key);
                    }}
                    onDragEnd={endDrag}
                    onKeyDown={(e) => {
                      const step = e.key === "ArrowUp" ? -1 : e.key === "ArrowDown" ? 1 : 0;
                      if (!step) return;
                      e.preventDefault();
                      const target = SLOTS[index + step];
                      if (!target || saving) return;
                      dragRef.current = slot.key;
                      drop(target.key);
                      if (swapSlots(pick, slot.key, target.key, cat.modules)) {
                        requestAnimationFrame(() => document.getElementById(`${ids}-drag-${target.key}`)?.focus());
                      }
                    }}
                  >
                    ⠿
                  </button>
                ) : (
                  <span aria-hidden="true" />
                )}
                <label htmlFor={`${ids}-${slot.key}`}>{slot.label}</label>
                <select
                  id={`${ids}-${slot.key}`}
                  value={now}
                  onChange={(e) => setPick(place(pick, slot.key, e.target.value))}
                >
                  {slot.size !== "large" ? (
                    <option value="">Nothing here</option>
                  ) : (
                    !now && (
                      <option value="" disabled>
                        {PICK_BIG}
                      </option>
                    )
                  )}
                  {fits.map((m) => (
                    <option key={m.id} value={m.id}>
                      {m.name}
                    </option>
                  ))}
                </select>
                {purpose && <small className="home-muted">{purpose}</small>}
              </div>
            );
          })}
          <div className="home-edit-actions">
            <button type="button" className="primary" disabled={saving || !pick.large} onClick={() => void save()}>
              Save
            </button>
            <button
              type="button"
              className="quiet"
              disabled={saving || !cat.presets.some((p) => p.id === "command_center")}
              onClick={() => {
                const defaults = cat.presets.find((p) => p.id === "command_center");
                if (defaults) void save({ ...defaults.pick, preset: defaults.id });
              }}
            >
              Reset to default
            </button>
            <button type="button" className="quiet" disabled={saving} onClick={() => onDone(false)}>
              Cancel
            </button>
          </div>
        </>
      )}
    </section>
  );
}
