import { errorText } from "./errorText";
import { useEffect, useEffectEvent, useRef, useState, type FormEvent, type ReactNode } from "react";
import { getBehavior, saveBehavior, type Behavior as Shape, type BehaviorPage, type Lane } from "./api";
import { PRODUCT_NAME } from "./brand";
import { ChangeRows } from "./ChangeRows";
import { ActivityDensityPicker } from "./features/activity-density/ActivityDensityPicker";
import { CreativeMomentsSetting } from "./features/creative-moments/CreativeMoments";
import { ProactiveDialSetting } from "./features/proactive-conversations/ProactiveConversations";
import {
  loadActivityDensity,
  saveActivityDensity,
  type ActivityDensity,
} from "./features/activity-density/density";
import { CustomChipsEditor } from "./features/settings/CustomChips";
import { useSettingSave, type SettingToast } from "./features/settings/useSettingSave";
import { saveStayOpen, useStayOpen } from "./features/trace-tree/prefs";
import { ToastStack } from "./features/toasts/ToastStack";
import { SelfImprove } from "./SelfImprove";
import { Toggle } from "./Toggle";

export const AUTOCOMPLETE_NOTE =
  "Muted ghost text finishes your line in the composer; Tab accepts. Off by default.";
export const COMPOSER_GLOW_NOTE = "Soft light around the composer while a reply comes in. Off by default.";
export const SUGGESTIONS_NOTE =
  "A few next steps to tap in the composer, on Home and after replies. They learn from what you pick.";
export const SEND_REPLY_CHIPS_NOTE =
  "Off puts a reply's own suggestions in the box, so you can edit them before you send. Other chips send on click. Shift+click or Alt+click always puts a chip's text in the box.";
export const ACTIVITY_DENSITY_NOTE =
  "How much tool and thinking activity the chat log shows. Formerly under the chat header.";
export const LANE_NOTE =
  "When two suggestions in a chat are close, the one on this side goes first. A much stronger one still leads.";
const LANES: { value: Lane; label: string }[] = [
  { value: "coding", label: "Coding" },
  { value: "life", label: "Life" },
];
const laneLabel = (lane: Lane) => LANES.find((l) => l.value === lane)?.label ?? "Coding";
export const QUIET_NOTE = "Leave both empty for no quiet hours.";
export const SCHEDULE_NOTE =
  "Quiet hours pause in-app toasts and non-critical OS notifications, and hold back Pulse digests and suggestions. Safety-critical Print Lab failures still break through when allowed in Settings → General. Scheduled automations still run.";
export const DOCK_NOTE =
  "Main pages become rearrangeable tabs in side-by-side panes: drag a tab to move it, drop it on a pane's edge to split, drag the divider to resize. Off keeps today's fixed layout. Your layout is saved on this computer.";

function quietLabel(b: Shape) {
  return b.quietStart ? `${b.quietStart}–${b.quietEnd}` : "None";
}

/** Settings → Behavior: the tray, the composer, and limits on scheduled
 * work, saved in shell.json. `readOnly` is the web app's view. */
export function Behavior({
  tray,
  readOnly = false,
  onCloseToTray,
  onToast,
  dock,
  chatExtras,
  notificationExtras,
  housekeepingExtras,
}: {
  /** This platform has a tray. */
  tray: boolean;
  readOnly?: boolean;
  /** Settings keeps its own copy of the tray choice for General's save. */
  onCloseToTray?: (on: boolean) => void;
  onToast?: SettingToast;
  /** Dockable panels, on the desktop shell only; absent anywhere else. */
  dock?: { on: boolean; onToggle: (on: boolean) => void } | null;
  chatExtras?: ReactNode;
  notificationExtras?: ReactNode;
  housekeepingExtras?: ReactNode;
}) {
  const [page, setPage] = useState<BehaviorPage | null>(null);
  const [start, setStart] = useState("");
  const [end, setEnd] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const stayOpen = useStayOpen();
  const [density, setDensity] = useState<ActivityDensity>(loadActivityDensity);
  const { error, errorScope, localNotices, notifySaved, runSave } = useSettingSave<"chat" | "notifications">(onToast);
  const pageRef = useRef<BehaviorPage | null>(null);
  const startRef = useRef("");
  const endRef = useRef("");
  const queueRef = useRef<Promise<void>>(Promise.resolve());

  useEffect(() => {
    pageRef.current = page;
  }, [page]);
  useEffect(() => {
    startRef.current = start;
  }, [start]);
  useEffect(() => {
    endRef.current = end;
  }, [end]);

  function applySaved(next: BehaviorPage, syncQuiet: boolean) {
    const was = pageRef.current?.behavior;
    pageRef.current = next;
    setPage(next);
    if (syncQuiet || !was || startRef.current === was.quietStart) {
      startRef.current = next.behavior.quietStart;
      setStart(next.behavior.quietStart);
    }
    if (syncQuiet || !was || endRef.current === was.quietEnd) {
      endRef.current = next.behavior.quietEnd;
      setEnd(next.behavior.quietEnd);
    }
  }

  // Runs each time this page shows. A quiet hour typed and not saved keeps the
  // edit; untouched, it takes the saved one.
  const refresh = useEffectEvent((next: BehaviorPage) => {
    applySaved(next, false);
  });
  useEffect(() => {
    getBehavior().then(
      (next) => refresh(next),
      (err) => setNote(errorText(err)),
    );
  }, []);

  if (!page) return <p className="note">{note ?? "Loading…"}</p>;
  const loaded = page;
  const b = loaded.behavior;

  if (readOnly) {
    return (
      <dl aria-label="Behavior">
        {tray && (
          <>
            <dt>Close to tray</dt>
            <dd>{loaded.closeToTray ? "On" : "Off"}</dd>
          </>
        )}
        <dt>Suggestions</dt>
        <dd>{b.suggestions ? "On" : "Off"}</dd>
        {b.suggestions && (
          <>
            <dt>Send reply suggestions on click</dt>
            <dd>{b.sendReplyChips ? "On" : "Off"}</dd>
            <dt>Suggestions lean toward</dt>
            <dd>{laneLabel(b.lane)}</dd>
            <CustomChipsEditor readOnly />
          </>
        )}
        <dt>Sentence autocomplete</dt>
        <dd>{b.autocomplete ? "On" : "Off"}</dd>
        <dt>Composer glow</dt>
        <dd>{b.composerGlow ? "On" : "Off"}</dd>
        <dt>Quiet hours</dt>
        <dd>{quietLabel(b)}</dd>
      </dl>
    );
  }

  function enqueueSave(
    build: (base: BehaviorPage) => { closeToTray: boolean; next: Shape },
    done: string | null,
    scope: "chat" | "notifications",
    syncQuiet = false,
  ) {
    const job = async () => {
      const base = pageRef.current;
      if (!base) return;
      const { closeToTray, next } = build(base);
      const saved = await runSave(done, () => saveBehavior(closeToTray, next), scope);
      if (!saved) return;
      applySaved(saved, syncQuiet);
      if (saved.closeToTray !== base.closeToTray) onCloseToTray?.(saved.closeToTray);
    };
    const run = queueRef.current.then(job, job);
    queueRef.current = run.catch(() => undefined);
    return run;
  }

  function change(over: Partial<Shape>, done: string | null) {
    void enqueueSave(
      (base) => ({ closeToTray: base.closeToTray, next: { ...base.behavior, ...over } }),
      done,
      "chat",
    );
  }

  function saveQuiet(event: FormEvent) {
    event.preventDefault();
    const quietStart = start;
    const quietEnd = end;
    void enqueueSave(
      (base) => ({
        closeToTray: base.closeToTray,
        next: { ...base.behavior, quietStart, quietEnd },
      }),
      quietStart || quietEnd ? "Quiet hours saved" : "No quiet hours",
      "notifications",
      true,
    );
  }

  return (
    <div className="behavior settings-cards" role="group" aria-label="Behavior">
      <section className="settings-group" aria-label="Chat & writing">
        <h2>Chat &amp; writing</h2>
        <Toggle checked={b.suggestions} onChange={(on) => change({ suggestions: on }, "Suggestions saved")}>
          Suggestions
        </Toggle>
        <p className="note">{SUGGESTIONS_NOTE}</p>
        {b.suggestions && (
          <>
            <Toggle
              checked={b.sendReplyChips}
              onChange={(on) => change({ sendReplyChips: on }, null)}
            >
              Send reply suggestions on click
            </Toggle>
            <p className="note">{SEND_REPLY_CHIPS_NOTE}</p>
            <label>
              Suggestions lean toward
              <select
                value={b.lane}
                onChange={(e) => change({ lane: e.target.value as Lane }, "Suggestions preference saved")}
              >
                {LANES.map((l) => (
                  <option key={l.value} value={l.value}>
                    {l.label}
                  </option>
                ))}
              </select>
            </label>
            <p className="note">{LANE_NOTE}</p>
            <CustomChipsEditor onSaved={(msg) => notifySaved(msg)} />
          </>
        )}
        <Toggle checked={b.autocomplete} onChange={(on) => change({ autocomplete: on }, "Sentence autocomplete saved")}>
          Sentence autocomplete
        </Toggle>
        <p className="note">{AUTOCOMPLETE_NOTE}</p>
        <Toggle checked={b.composerGlow} onChange={(on) => change({ composerGlow: on }, "Composer glow saved")}>
          Composer glow
        </Toggle>
        <p className="note">{COMPOSER_GLOW_NOTE}</p>
        <ActivityDensityPicker
          mode={density}
          onMode={(mode) => {
            setDensity(mode);
            saveActivityDensity(mode);
            notifySaved("Activity log saved");
          }}
        />
        <p className="note">{ACTIVITY_DENSITY_NOTE}</p>
        <Toggle
          checked={stayOpen}
          onChange={(on) => {
            saveStayOpen(on);
            notifySaved("Keep thinking open saved");
          }}
        >
          Keep thinking open
        </Toggle>
        <p className="note">Finished thinking stays open instead of folding to one line when the answer starts.</p>
        {dock && (
          <>
            <h3>Pages</h3>
            <Toggle checked={dock.on} onChange={dock.onToggle}>
              Dockable panels
            </Toggle>
            <p className="note">{DOCK_NOTE}</p>
          </>
        )}
        {error && errorScope === "chat" && (
          <p className="note warn" role="alert">
            {error}
          </p>
        )}
        {chatExtras}
      </section>
      <section className="settings-group" aria-label="Notifications & quiet hours">
        <h2>Notifications &amp; quiet hours</h2>
        {tray && (
          <Toggle
            checked={loaded.closeToTray}
            onChange={(on) =>
              void enqueueSave(
                (base) => ({ closeToTray: on, next: base.behavior }),
                "Close to tray saved",
                "notifications",
              )
            }
          >
            Closing the window keeps {PRODUCT_NAME} in the tray
          </Toggle>
        )}
        <form onSubmit={saveQuiet}>
          <div className="behavior-quiet-grid">
            <label>
              Quiet hours start
              <input type="time" value={start} onChange={(e) => setStart(e.target.value)} />
            </label>
            <label>
              Quiet hours end
              <input type="time" value={end} onChange={(e) => setEnd(e.target.value)} />
            </label>
          </div>
          <p className="note">{QUIET_NOTE}</p>
          <button type="submit">Save quiet hours</button>
        </form>
        <p className="note">{SCHEDULE_NOTE}</p>
        <ProactiveDialSetting />
        <CreativeMomentsSetting />
        {error && errorScope === "notifications" && (
          <p className="note warn" role="alert">
            {error}
          </p>
        )}
        {notificationExtras}
      </section>
      <section className="settings-group" aria-label="Housekeeping (automatic)">
        <h2>Housekeeping (automatic)</h2>
        {housekeepingExtras}
        <SelfImprove />
        <ChangeRows />
      </section>
      {!onToast && <ToastStack notices={localNotices} onAction={() => {}} />}
    </div>
  );
}
