import {
  closestCenter,
  DndContext,
  KeyboardSensor,
  PointerSensor,
  useSensor,
  useSensors,
  type DragEndEvent,
} from "@dnd-kit/core";
import {
  rectSortingStrategy,
  SortableContext,
  sortableKeyboardCoordinates,
  useSortable,
} from "@dnd-kit/sortable";
import { GripVertical, Search } from "lucide-react";
import { matchSorter } from "match-sorter";
import {
  useCallback,
  useEffect,
  useEffectEvent,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  homeCatalog,
  setHomeLayout,
  type HomeCatalog,
  type HomePick,
  type HomeTile,
  type SlotSize,
} from "../../api";
import { dialogOpen } from "../../chatKeys";
import { errorText } from "../../errorText";
import { useRovingTabs } from "../roving-tabs/useRovingTabs";
import {
  clonePick,
  findModuleSlot,
  placedCount,
  readSlot,
  safeAddAtSize,
  safeRemoveModule,
  safeSwapSlots,
  samePick,
  SIZE_LABELS,
  SLOTS,
} from "./layoutOps";
import { TilePreview } from "./TilePreview";
import { TileIcon } from "./tileVisuals";
import "./TilesHub.css";

const ALL_CATEGORY = "All";
const MAX_UNDO_HISTORY = 20;

function describeLayoutChange(
  prev: HomePick,
  next: HomePick,
  modules: HomeCatalog["modules"],
): string {
  const nameOf = (id: string) => modules.find((m) => m.id === id)?.name ?? id;
  const changed = SLOTS.filter((slot) => readSlot(prev, slot.key) !== readSlot(next, slot.key));
  if (changed.length === 0) return "Layout updated.";
  const parts = changed.slice(0, 3).map((slot) => {
    const before = readSlot(prev, slot.key);
    const after = readSlot(next, slot.key);
    if (before && after) return `${slot.label}: replaced ${nameOf(before)} with ${nameOf(after)}`;
    if (after) return `${slot.label}: added ${nameOf(after)}`;
    return `${slot.label}: removed ${nameOf(before)}`;
  });
  const extra = changed.length > 3 ? ` (+${changed.length - 3} more)` : "";
  return `${parts.join("; ")}${extra}.`;
}

interface SortableSlotProps {
  slot: (typeof SLOTS)[number];
  index: number;
  moduleId: string;
  moduleName: string;
  saving: boolean;
  onArrowSwap: (from: string, to: string) => void;
  onRemove: (moduleId: string) => void;
  dragIdPrefix: string;
}

function SortableSlotCard({
  slot,
  index,
  moduleId,
  moduleName,
  saving,
  onArrowSwap,
  onRemove,
  dragIdPrefix,
}: SortableSlotProps) {
  const {
    attributes,
    listeners,
    setNodeRef,
    transform,
    transition,
    isDragging,
  } = useSortable({ id: slot.key, disabled: saving });

  const style = {
    transform: transform
      ? `translate3d(${Math.round(transform.x)}px, ${Math.round(transform.y)}px, 0)`
      : undefined,
    transition,
  };

  return (
    <div
      ref={setNodeRef}
      style={style}
      className={`tiles-hub-slot${slot.size === "large" ? " is-large" : ""}${isDragging ? " is-dragging" : ""}`}
      data-slot={slot.key}
    >
      <button
        id={`${dragIdPrefix}-drag-${slot.key}`}
        type="button"
        className="tiles-hub-drag"
        disabled={saving || !moduleId}
        aria-label={
          moduleId
            ? `Move ${moduleName} from ${slot.label}`
            : `Empty ${slot.label}`
        }
        {...attributes}
        {...listeners}
        onKeyDown={(event) => {
          const step =
            event.key === "ArrowUp" || event.key === "ArrowLeft"
              ? -1
              : event.key === "ArrowDown" || event.key === "ArrowRight"
                ? 1
                : 0;
          if (step !== 0 && !saving && moduleId) {
            const target = SLOTS[index + step];
            if (target) {
              event.preventDefault();
              event.stopPropagation();
              onArrowSwap(slot.key, target.key);
              requestAnimationFrame(() =>
                document.getElementById(`${dragIdPrefix}-drag-${target.key}`)?.focus(),
              );
              return;
            }
          }
          listeners?.onKeyDown?.(event);
        }}
      >
        <GripVertical size={14} strokeWidth={1.8} aria-hidden="true" focusable={false} />
      </button>
      <div className="tiles-hub-slot-meta">
        <span className="tiles-hub-slot-label">
          {slot.label} · {SIZE_LABELS[slot.size]}
        </span>
        <span className="tiles-hub-slot-name">
          {moduleId ? moduleName : "Empty"}
        </span>
      </div>
      {moduleId && slot.size !== "large" && (
        <button
          type="button"
          className="quiet"
          disabled={saving}
          aria-label={`Remove ${moduleName} from ${slot.label}`}
          onClick={() => onRemove(moduleId)}
        >
          Remove
        </button>
      )}
    </div>
  );
}

/** Redesigned Tiles Hub: edit history with Undo, unsaved-changes guard,
 * `@dnd-kit/sortable` placed strip, category tabs, `match-sorter` fuzzy
 * search, grouped multi-size gallery cards with previews, and safe swaps. */
export function TilesHub({
  onDone,
  liveTiles,
}: {
  onDone: (saved: boolean) => void;
  liveTiles?: Record<string, HomeTile>;
}) {
  const [cat, setCat] = useState<HomeCatalog | null>(null);
  const [savedPick, setSavedPick] = useState<HomePick | null>(null);
  const [pick, setPick] = useState<HomePick | null>(null);
  const [undoStack, setUndoStack] = useState<HomePick[]>([]);
  const [bannerMessage, setBannerMessage] = useState<string | null>(null);
  const [activeCategory, setActiveCategory] = useState<string>(ALL_CATEGORY);
  const [query, setQuery] = useState("");
  const [selectedSizes, setSelectedSizes] = useState<Record<string, SlotSize>>({});
  const [note, setNote] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [saving, setSaving] = useState(false);
  const [confirmDiscard, setConfirmDiscard] = useState(false);

  const ids = useId();
  const headingId = useId();
  const discardDescId = useId();
  const panelRef = useRef<HTMLElement>(null);
  const cancelBtnRef = useRef<HTMLButtonElement>(null);
  const keepEditingBtnRef = useRef<HTMLButtonElement>(null);
  const undoBtnRef = useRef<HTMLButtonElement>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const restoreFocusOnCloseRef = useRef(false);
  const rovingTabs = useRovingTabs({ orientation: "horizontal" });

  const isDirty = Boolean(pick && savedPick && !samePick(pick, savedPick));

  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );

  const clearSessionHistory = useCallback(() => {
    setUndoStack([]);
    setBannerMessage(null);
  }, []);

  const dismissDiscardWithoutRestore = useCallback(() => {
    restoreFocusOnCloseRef.current = false;
    openerRef.current = null;
    setConfirmDiscard(false);
  }, []);

  const requestClose = useCallback(
    (trigger?: HTMLElement | null) => {
      if (saving) return;
      if (isDirty) {
        if (!confirmDiscard) {
          openerRef.current =
            trigger ??
            (document.activeElement instanceof HTMLElement ? document.activeElement : null);
          setConfirmDiscard(true);
        }
        return;
      }
      clearSessionHistory();
      onDone(false);
    },
    [clearSessionHistory, confirmDiscard, isDirty, onDone, saving],
  );

  const cancelOnEscape = useEffectEvent(() => {
    if (confirmDiscard) {
      restoreFocusOnCloseRef.current = true;
      setConfirmDiscard(false);
      return;
    }
    requestClose();
  });

  useEffect(() => {
    panelRef.current?.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    if (confirmDiscard) {
      keepEditingBtnRef.current?.focus({ preventScroll: true });
      return;
    }
    if (!restoreFocusOnCloseRef.current) return;
    restoreFocusOnCloseRef.current = false;
    const opener = openerRef.current;
    openerRef.current = null;
    const canFocusOpener =
      opener &&
      opener.isConnected &&
      panelRef.current?.contains(opener) &&
      !(opener as HTMLButtonElement).disabled &&
      opener.getAttribute("aria-disabled") !== "true";
    if (canFocusOpener) {
      opener.focus({ preventScroll: true });
    } else {
      cancelBtnRef.current?.focus({ preventScroll: true });
    }
  }, [confirmDiscard]);

  useEffect(() => {
    if (!cat && !note) return;
    if (document.activeElement !== panelRef.current) return;
    panelRef.current
      ?.querySelector<HTMLElement>("button, input, select")
      ?.focus({ preventScroll: true });
  }, [cat, note]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      const el = panelRef.current;
      if (!el || el.closest("[hidden]") || !el.contains(document.activeElement)) return;
      if (dialogOpen() && !confirmDiscard) return;
      event.preventDefault();
      cancelOnEscape();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [confirmDiscard]);

  const refresh = useEffectEvent((c: HomeCatalog) => {
    if (!cat) setNote(null);
    setCat(c);
    setSavedPick(c.current);
    if (!pick || samePick(pick, cat?.current ?? null)) {
      setPick(c.current);
    }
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
      (err) => {
        if (active) setNote(errorText(err, "Couldn't load the Home tiles."));
      },
    );
    return () => {
      active = false;
    };
  }, [attempt]);

  const categories = useMemo(() => {
    if (!cat) return [ALL_CATEGORY];
    const seen = new Set<string>();
    const list: string[] = [ALL_CATEGORY];
    for (const m of cat.modules) {
      if (m.category && !seen.has(m.category)) {
        seen.add(m.category);
        list.push(m.category);
      }
    }
    return list;
  }, [cat]);

  const filteredModules = useMemo(() => {
    if (!cat) return [];
    const inCat =
      activeCategory === ALL_CATEGORY
        ? cat.modules
        : cat.modules.filter((m) => m.category === activeCategory);
    const q = query.trim();
    if (!q) return inCat;
    return matchSorter(inCat, q, { keys: ["name", "purpose", "category", "id"] });
  }, [cat, activeCategory, query]);

  function commitEdit(nextPick: HomePick, message: string | null) {
    if (!pick || !cat || samePick(pick, nextPick)) return;
    const prevSnapshot = clonePick(pick);
    setUndoStack((stack) => [...stack.slice(-(MAX_UNDO_HISTORY - 1)), prevSnapshot]);
    setNote(null);
    dismissDiscardWithoutRestore();
    setPick(nextPick);
    setBannerMessage(message || describeLayoutChange(prevSnapshot, nextPick, cat.modules));
  }

  function handleUndo() {
    if (saving || undoStack.length === 0) return;
    const prev = undoStack[undoStack.length - 1];
    const remaining = undoStack.length - 1;
    const undoWasFocused = document.activeElement === undoBtnRef.current;
    setPick(prev);
    setUndoStack((stack) => stack.slice(0, -1));
    setNote(null);
    dismissDiscardWithoutRestore();
    setBannerMessage(
      remaining > 0
        ? `Restored previous layout (${remaining} undo ${remaining === 1 ? "step" : "steps"} left).`
        : "Restored previous layout.",
    );
    if (remaining === 0 && undoWasFocused) {
      panelRef.current?.focus({ preventScroll: true });
    }
  }

  async function save(layout: HomePick | null = pick) {
    if (!layout || !layout.large || saving) return;
    setSaving(true);
    try {
      await setHomeLayout(layout);
      setSavedPick(layout);
      dismissDiscardWithoutRestore();
      clearSessionHistory();
      setNote(null);
      setSaving(false);
      onDone(true);
    } catch (err) {
      setNote(errorText(err, "Couldn't save Home. Try again."));
      setSaving(false);
    }
  }

  function applySwap(from: string, to: string) {
    if (!pick || !cat || saving || from === to) return;
    const next = safeSwapSlots(pick, from, to, cat.modules);
    if (!next) {
      const msg =
        "Those tiles can't swap places. Each tile has to fit its new size, and the Big tile can't be empty.";
      setNote(msg);
      return;
    }
    const fromId = readSlot(pick, from);
    const toId = readSlot(pick, to);
    const fromName = cat.modules.find((m) => m.id === fromId)?.name ?? fromId;
    const toName = toId ? (cat.modules.find((m) => m.id === toId)?.name ?? toId) : null;
    const toLabel = SLOTS.find((s) => s.key === to)?.label ?? to;
    const msg = toName
      ? `${fromName} moved to ${toLabel}. Swapped with ${toName}.`
      : `${fromName} moved to ${toLabel}.`;
    commitEdit(next, msg);
  }

  function handleDragEnd(event: DragEndEvent) {
    const { active, over } = event;
    if (!over || active.id === over.id) return;
    applySwap(String(active.id), String(over.id));
  }

  function handlePreset(
    presetId: string,
    label: string,
    presetPick: HomePick,
    customMessage?: string,
  ) {
    if (!pick || saving) return;
    const nextPick = clonePick({ ...presetPick, preset: presetId });
    commitEdit(nextPick, customMessage ?? `Switched to ${label} preset.`);
  }

  function handleAddOrResize(moduleId: string, size: SlotSize) {
    if (!pick || !cat || saving) return;
    setSelectedSizes((cur) => ({ ...cur, [moduleId]: size }));
    const res = safeAddAtSize(pick, moduleId, size, cat.modules);
    if (!res) {
      setNote("That tile doesn't fit in that size right now.");
      return;
    }
    commitEdit(res.pick, res.note);
  }

  function handleRemove(moduleId: string) {
    if (!pick || !cat || saving) return;
    const res = safeRemoveModule(pick, moduleId, cat.modules);
    if (!res) {
      setNote("Keep at least one Big tile available.");
      return;
    }
    commitEdit(res.pick, res.note);
  }

  const slotAnnouncements = useMemo(() => {
    const nameOf = (key: string) => {
      if (!pick || !cat) return key;
      const id = readSlot(pick, key);
      return cat.modules.find((m) => m.id === id)?.name ?? "Empty slot";
    };
    const labelOf = (key: string) => SLOTS.find((s) => s.key === key)?.label ?? key;
    return {
      onDragStart: ({ active }: { active: { id: string | number } }) =>
        `Picked up ${nameOf(String(active.id))} from ${labelOf(String(active.id))}.`,
      onDragOver: ({
        active,
        over,
      }: {
        active: { id: string | number };
        over: { id: string | number } | null;
      }) =>
        over
          ? `${nameOf(String(active.id))} is over ${labelOf(String(over.id))}.`
          : `${nameOf(String(active.id))} is no longer over a slot.`,
      onDragEnd: ({
        active,
        over,
      }: {
        active: { id: string | number };
        over: { id: string | number } | null;
      }) =>
        over
          ? `Dropped ${nameOf(String(active.id))} on ${labelOf(String(over.id))}.`
          : `Cancelled moving ${nameOf(String(active.id))}.`,
      onDragCancel: ({ active }: { active: { id: string | number } }) =>
        `Cancelled moving ${nameOf(String(active.id))}.`,
    };
  }, [pick, cat]);

  return (
    <section
      ref={panelRef}
      className="tiles-hub"
      aria-labelledby={headingId}
      tabIndex={-1}
    >
      <div className="tiles-hub-head">
        <div className="tiles-hub-title-group">
          <h3 id={headingId}>Tiles Hub</h3>
          {pick && (
            <span className="tiles-hub-count">
              {placedCount(pick)} / {SLOTS.length} slots used
            </span>
          )}
        </div>
        <div className="tiles-hub-head-actions">
          {cat && pick && (
            <>
              <button
                type="button"
                className="primary"
                disabled={saving || !pick.large}
                onClick={() => void save()}
              >
                {saving ? "Saving…" : "Save"}
              </button>
              <button
                type="button"
                className="quiet"
                disabled={saving || !cat.presets.some((p) => p.id === "command_center")}
                onClick={() => {
                  const defaults = cat.presets.find((p) => p.id === "command_center");
                  if (defaults) {
                    handlePreset(
                      defaults.id,
                      defaults.label,
                      defaults.pick,
                      `Reset to ${defaults.label} layout.`,
                    );
                  }
                }}
              >
                Reset to default
              </button>
            </>
          )}
          <button
            ref={cancelBtnRef}
            type="button"
            className="quiet"
            disabled={saving}
            onClick={(event) => requestClose(event.currentTarget)}
          >
            Cancel
          </button>
        </div>
      </div>

      {note && (
        <p className="note status--error" role={cat ? "status" : "alert"}>
          {note}
        </p>
      )}
      {!cat && note && (
        <div className="tiles-hub-head-actions">
          <button
            type="button"
            className="primary"
            onClick={() => {
              panelRef.current?.focus({ preventScroll: true });
              setNote(null);
              setAttempt((n) => n + 1);
            }}
          >
            Try again
          </button>
          <button
            type="button"
            className="quiet"
            onClick={() => {
              clearSessionHistory();
              onDone(false);
            }}
          >
            Close
          </button>
        </div>
      )}
      {!cat && !note && <p className="empty">Loading tiles…</p>}

      {confirmDiscard && (
        <div
          className="tiles-hub-discard"
          role="alertdialog"
          aria-label="Unsaved changes"
          aria-describedby={discardDescId}
        >
          <p id={discardDescId}>You have unsaved tile changes.</p>
          <div className="tiles-hub-head-actions">
            <button
              type="button"
              className="quiet"
              onClick={() => {
                dismissDiscardWithoutRestore();
                clearSessionHistory();
                setNote(null);
                if (savedPick) setPick(savedPick);
                onDone(false);
              }}
            >
              Discard changes
            </button>
            <button
              ref={keepEditingBtnRef}
              type="button"
              className="primary"
              onClick={() => {
                restoreFocusOnCloseRef.current = true;
                setConfirmDiscard(false);
              }}
            >
              Keep editing
            </button>
          </div>
        </div>
      )}

      {bannerMessage && (
        <div className="tiles-hub-banner" role="status" aria-live="polite" aria-atomic="true">
          <span className="tiles-hub-banner-text">{bannerMessage}</span>
          {undoStack.length > 0 && (
            <button
              ref={undoBtnRef}
              type="button"
              className="quiet"
              disabled={saving}
              onClick={handleUndo}
            >
              Undo
            </button>
          )}
        </div>
      )}

      {cat && pick && (
        <>
          <div className="tiles-hub-presets" role="group" aria-label="Start from">
            {cat.presets.map((p) => (
              <button
                key={p.id}
                type="button"
                aria-pressed={pick.preset === p.id}
                disabled={saving}
                onClick={() => handlePreset(p.id, p.label, p.pick)}
              >
                {p.label}
              </button>
            ))}
          </div>

          <div>
            <p className="tiles-hub-section-label">
              Current layout · Drag handles or use arrow keys to swap slots
            </p>
            <DndContext
              sensors={sensors}
              collisionDetection={closestCenter}
              accessibility={{ announcements: slotAnnouncements }}
              onDragEnd={handleDragEnd}
            >
              <SortableContext
                items={SLOTS.map((s) => s.key)}
                strategy={rectSortingStrategy}
              >
                <div className="tiles-hub-slots">
                  {SLOTS.map((slot, index) => {
                    const moduleId = readSlot(pick, slot.key);
                    const mod = cat.modules.find((m) => m.id === moduleId);
                    return (
                      <SortableSlotCard
                        key={slot.key}
                        slot={slot}
                        index={index}
                        moduleId={moduleId}
                        moduleName={mod?.name ?? moduleId}
                        saving={saving}
                        onArrowSwap={applySwap}
                        onRemove={handleRemove}
                        dragIdPrefix={ids}
                      />
                    );
                  })}
                </div>
              </SortableContext>
            </DndContext>
          </div>

          <div className="tiles-hub-filters">
            <div
              className="tiles-hub-tabs"
              role="tablist"
              aria-label="Tile categories"
              onKeyDown={rovingTabs.onKeyDown}
            >
              {categories.map((category) => (
                <button
                  key={category}
                  type="button"
                  role="tab"
                  className="tiles-hub-tab"
                  aria-selected={activeCategory === category}
                  tabIndex={activeCategory === category ? 0 : -1}
                  onClick={() => setActiveCategory(category)}
                >
                  {category}
                </button>
              ))}
            </div>
            <label className="tiles-hub-search">
              <Search
                size={14}
                strokeWidth={1.85}
                aria-hidden="true"
                focusable={false}
                className="tiles-hub-search-icon"
              />
              <input
                type="search"
                aria-label="Search tiles"
                placeholder="Search tiles…"
                value={query}
                onChange={(event) => setQuery(event.target.value)}
              />
            </label>
          </div>

          {filteredModules.length === 0 ? (
            <p className="tiles-hub-empty">
              No tiles match “{query.trim()}”. Try another search or category.
            </p>
          ) : (
            <div className="tiles-hub-grid" aria-label="Tile gallery">
              {filteredModules.map((mod) => {
                const placedSlot = findModuleSlot(pick, mod.id);
                const chosenSize: SlotSize =
                  placedSlot?.size ??
                  (selectedSizes[mod.id] && mod.sizes.includes(selectedSizes[mod.id]!)
                    ? selectedSizes[mod.id]!
                    : mod.sizes[0] ?? "small");
                return (
                  <article
                    key={mod.id}
                    className={`tiles-hub-card${placedSlot ? " is-placed" : ""}`}
                    aria-label={mod.name}
                  >
                    <div className="tiles-hub-card-head">
                      <span className="tiles-hub-card-title">
                        <TileIcon moduleId={mod.id} size={15} />
                        <span>{mod.name}</span>
                      </span>
                      <div
                        className="tiles-hub-size-pills"
                        role="group"
                        aria-label={`${mod.name} sizes`}
                      >
                        {mod.sizes.map((size) => (
                          <button
                            key={size}
                            type="button"
                            className="tiles-hub-size-pill"
                            aria-pressed={chosenSize === size}
                            disabled={saving}
                            onClick={() => {
                              setSelectedSizes((cur) => ({ ...cur, [mod.id]: size }));
                              if (placedSlot && placedSlot.size !== size) {
                                handleAddOrResize(mod.id, size);
                              }
                            }}
                          >
                            {SIZE_LABELS[size]}
                          </button>
                        ))}
                      </div>
                    </div>

                    <TilePreview
                      module={mod}
                      size={chosenSize}
                      liveTile={liveTiles?.[mod.id]}
                    />

                    <div className="tiles-hub-card-foot">
                      <p className="tiles-hub-purpose">{mod.purpose}</p>
                      {placedSlot ? (
                        <button
                          type="button"
                          className="quiet"
                          disabled={saving}
                          aria-label={`Remove ${mod.name}`}
                          onClick={() => handleRemove(mod.id)}
                        >
                          Remove
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="primary"
                          disabled={saving}
                          aria-label={`Add ${mod.name}`}
                          onClick={() => handleAddOrResize(mod.id, chosenSize)}
                        >
                          Add
                        </button>
                      )}
                    </div>
                  </article>
                );
              })}
            </div>
          )}
        </>
      )}
    </section>
  );
}
