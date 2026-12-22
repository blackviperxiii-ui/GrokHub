import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  type CSSProperties,
  type ReactNode,
  type SyntheticEvent,
} from "react";
import {
  DndContext,
  DragOverlay,
  KeyboardSensor,
  MouseSensor,
  TouchSensor,
  pointerWithin,
  useDraggable,
  useDroppable,
  useSensor,
  useSensors,
  type Announcements,
  type CollisionDetection,
  type DragEndEvent,
  type DragOverEvent,
  type DragStartEvent,
  type KeyboardCoordinateGetter,
} from "@dnd-kit/core";
import type { BoardAct, BoardLane } from "../../api";
import {
  KEYBOARD_HELP,
  cardIdOf,
  cardKey,
  dropAct,
  keyDirection,
  laneKey,
  lessMotion,
  stepTarget,
  type DragTarget,
} from "./dragTargets";
import "./BoardDnd.css";

export type ActiveDrag = { id: string; lane: BoardLane };

type DragState = { active: ActiveDrag | null; over: DragTarget | null };

const DragContext = createContext<DragState>({ active: null, over: null });

/** A press that starts in a field or selectable card text keeps selecting instead of dragging. */
const TEXT_FIELD =
  "input, textarea, select, [contenteditable='true'], .board-notes, .board-report pre, .work-checkpoint";
const MOUSE_DISTANCE_PX = 5;
const TOUCH_HOLD_MS = 180;
const TOUCH_SLOP_PX = 8;

function targetOf(data: Record<string, unknown> | undefined): DragTarget | null {
  return (data?.target as DragTarget | undefined) ?? null;
}

/** Moves cards between lanes by pointer, touch or keyboard. It owns no board
 * state: `active` and `onActiveChange` let the page react to a drag (Follow up
 * shows only while one runs), and `onDrop` hands the board the change. */
export function BoardDndProvider({
  children,
  active,
  over,
  onActiveChange,
  onOverChange,
  order,
  describe,
  preview,
  onDrop,
}: {
  children: ReactNode;
  active: ActiveDrag | null;
  over: DragTarget | null;
  onActiveChange: (active: ActiveDrag | null) => void;
  onOverChange: (over: DragTarget | null) => void;
  /** Every drop spot in reading order: each lane's cards, then the lane. */
  order: string[];
  /** A card's title or a lane's name, for the screen reader. */
  describe: (key: string) => string;
  preview: (id: string) => ReactNode;
  onDrop: (id: string, act: BoardAct) => void;
}) {
  const orderRef = useRef(order);
  const onActiveChangeRef = useRef(onActiveChange);
  const onOverChangeRef = useRef(onOverChange);
  useLayoutEffect(() => {
    orderRef.current = order;
    onActiveChangeRef.current = onActiveChange;
    onOverChangeRef.current = onOverChange;
  }, [order, onActiveChange, onOverChange]);
  const keyTarget = useRef<string | null>(null);
  useEffect(() => {
    return () => {
      keyTarget.current = null;
      onActiveChangeRef.current(null);
      onOverChangeRef.current(null);
    };
  }, []);

  const coordinateGetter = useCallback<KeyboardCoordinateGetter>((event, { context }) => {
    const forward = keyDirection(event.code);
    if (forward === null || !keyTarget.current) return undefined;
    event.preventDefault();
    keyTarget.current = stepTarget(orderRef.current, keyTarget.current, forward);
    const rect = context.droppableRects.get(keyTarget.current);
    return rect ? { x: rect.left, y: rect.top } : undefined;
  }, []);

  const sensors = useSensors(
    useSensor(MouseSensor, { activationConstraint: { distance: MOUSE_DISTANCE_PX } }),
    useSensor(TouchSensor, {
      activationConstraint: { delay: TOUCH_HOLD_MS, tolerance: TOUCH_SLOP_PX },
    }),
    useSensor(KeyboardSensor, { coordinateGetter }),
  );

  // A pointer drops where it is, preferring the card under it to the lane
  // around it. The keyboard drops on the spot its arrow keys last chose.
  const collisionDetection = useCallback<CollisionDetection>((args) => {
    if (args.pointerCoordinates) {
      const hits = pointerWithin(args);
      const card = hits.find((hit) => cardIdOf(String(hit.id)) !== null);
      return card ? [card] : hits;
    }
    const wanted = keyTarget.current;
    const container = args.droppableContainers.find((c) => c.id === wanted);
    return container ? [{ id: container.id, data: { droppableContainer: container } }] : [];
  }, []);

  const announcements = useMemo<Announcements>(
    () => ({
      onDragStart: ({ active: a }) => `Picked up ${describe(String(a.id))}.`,
      onDragOver: ({ active: a, over: o }) => {
        if (!o) return `${describe(String(a.id))} is not over a drop spot.`;
        return o.id === a.id
          ? `${describe(String(a.id))} is back where it started.`
          : `${describe(String(a.id))} is over ${describe(String(o.id))}.`;
      },
      onDragEnd: ({ active: a, over: o }) =>
        o && o.id !== a.id
          ? `Dropped ${describe(String(a.id))} on ${describe(String(o.id))}.`
          : `Dropped ${describe(String(a.id))} where it was.`,
      onDragCancel: ({ active: a }) => `Move cancelled. ${describe(String(a.id))} stays put.`,
    }),
    [describe],
  );

  function start(event: DragStartEvent) {
    const id = cardIdOf(String(event.active.id));
    if (id === null) return;
    keyTarget.current = cardKey(id);
    onActiveChange({ id, lane: event.active.data.current?.lane as BoardLane });
  }

  function hover(event: DragOverEvent) {
    onOverChange(targetOf(event.over?.data.current));
  }

  function end(event: DragEndEvent) {
    const id = cardIdOf(String(event.active.id));
    const from = id === null ? null : { id, lane: event.active.data.current?.lane as BoardLane };
    const target = targetOf(event.over?.data.current);
    keyTarget.current = null;
    onActiveChange(null);
    onOverChange(null);
    const act = from ? dropAct(from, target) : null;
    if (from && act) onDrop(from.id, act);
  }

  function cancel() {
    keyTarget.current = null;
    onActiveChange(null);
    onOverChange(null);
  }

  const state = useMemo(() => ({ active, over }), [active, over]);
  const still = lessMotion();

  return (
    <DndContext
      sensors={sensors}
      collisionDetection={collisionDetection}
      onDragStart={start}
      onDragOver={hover}
      onDragEnd={end}
      onDragCancel={cancel}
      accessibility={{
        announcements,
        screenReaderInstructions: { draggable: KEYBOARD_HELP },
      }}
    >
      <DragContext value={state}>{children}</DragContext>
      <DragOverlay dropAnimation={still ? null : undefined}>
        {active ? preview(active.id) : null}
      </DragOverlay>
    </DndContext>
  );
}

/** Drag wiring for one card. Spread `rowProps` on the card, `handleProps` on
 * its Drag card button and set `handleRef` on that button. */
export function useBoardCard(
  card: { id: string; lane: BoardLane },
  { draggable, droppable }: { draggable: boolean; droppable: boolean },
) {
  const { active, over } = useContext(DragContext);
  const drag = useDraggable({
    id: cardKey(card.id),
    data: { lane: card.lane },
    disabled: !draggable,
  });
  const drop = useDroppable({
    id: cardKey(card.id),
    data: { target: { kind: "card", id: card.id, lane: card.lane } satisfies DragTarget },
    disabled: !droppable,
  });
  const { setNodeRef: setDragRef } = drag;
  const { setNodeRef: setDropRef } = drop;
  const attach = useCallback(
    (node: HTMLElement | null) => {
      setDragRef(node);
      setDropRef(node);
    },
    [setDragRef, setDropRef],
  );

  const listeners: Record<string, (event: SyntheticEvent) => void> = {};
  for (const [name, handler] of Object.entries(drag.listeners ?? {})) {
    listeners[name] = (event) => {
      const at = event.target;
      if (at instanceof Element && at.closest(TEXT_FIELD)) return;
      handler(event);
    };
  }

  return {
    attach,
    rowProps: listeners,
    attachHandle: drag.setActivatorNodeRef,
    handleProps: drag.attributes,
    dragging: drag.isDragging,
    dropAbove:
      active !== null &&
      active.id !== card.id &&
      over?.kind === "card" &&
      over.id === card.id,
  };
}

/** One lane of the board, and a drop spot for a card from another lane. */
export function BoardLaneSection({
  lane,
  label,
  className,
  children,
}: {
  lane: BoardLane;
  label: string;
  className: string;
  children: ReactNode;
}) {
  const { active, over } = useContext(DragContext);
  const { setNodeRef } = useDroppable({
    id: laneKey(lane),
    data: { target: { kind: "lane", lane } satisfies DragTarget },
  });
  const canTake = active !== null && active.lane !== lane;
  return (
    <section
      ref={setNodeRef}
      className={className}
      aria-label={label}
      data-drop={canTake ? "yes" : undefined}
      data-over={canTake && over?.lane === lane ? "yes" : undefined}
    >
      {children}
    </section>
  );
}

/** The picked-up card as it rides under the pointer or the keyboard's focus. */
export function BoardCardPreview({
  title,
  owner,
  laneLabel,
}: {
  title: string;
  owner: string;
  laneLabel: string;
}) {
  const lift: CSSProperties | undefined = lessMotion() ? undefined : { transform: "scale(1.02)" };
  return (
    <div className="board-card-preview" data-motion={lift ? "lift" : "still"} style={lift}>
      <span className="card-title">{title}</span>
      <span className="card-status">
        {owner} · from {laneLabel}
      </span>
    </div>
  );
}
