import { useId, useState, type ReactNode } from "react";
import { RotateCcw } from "lucide-react";
import { nextBand } from "./colorBands";
import { SafetyWarning } from "./SessionNotes";
import type { PrinterCapabilities, SafetyFinding, SettingGroup, SettingKind, SettingState, SettingValue } from "./sessionApi";
import type { OverrideKey } from "./slotMapping";

type Spec = SettingGroup["settings"][number];
type Revert = (keys: string[] | null, to: "ai" | "preset") => void;

/** Who chose a value, and one click back when that was the person. */
export function SettingSource({ setting, onRevert }: { setting: SettingState | undefined; onRevert: Revert }) {
  if (!setting || setting.source === "preset") return null;
  if (setting.source === "ai") return <span className="setting-pill" data-source="ai" title={setting.why}>AI</span>;
  const to = setting.recommended ? "ai" : "preset";
  const label = to === "ai" ? `Revert ${setting.label} to AI` : `Reset ${setting.label} to preset`;
  return (
    <>
      <span className="setting-pill" data-source="user">Custom</span>
      <button type="button" className="quiet setting-revert" aria-label={label}
        title={to === "ai" ? `Back to the AI's pick. ${setting.recommended?.why ?? ""}` : "Back to the preset"}
        onClick={() => onRevert([setting.key], to)}>
        <RotateCcw size={13} aria-hidden="true" />
      </button>
    </>
  );
}

/** The settings the drawer shows for this printer. */
export function visibleGroups(
  groups: SettingGroup[], settings: SettingState[], can: PrinterCapabilities | undefined, colors: { cfs: boolean; many: boolean },
): SettingGroup[] {
  const known = new Set(settings.map((s) => s.key));
  const shows = (group: string, key: string) => {
    // The simple view has these two.
    if (key === "supports" || key === "calibration") return false;
    if (key === "chamberTemp" && can?.hasChamberTemp === false) return false;
    if (key === "auxFan" && can?.hasAuxFan === false) return false;
    if (group === "multicolor" && !colors.cfs && !colors.many) return false;
    return settings.length === 0 || known.has(key);
  };
  return groups
    .map((g) => ({ ...g, settings: g.settings.filter((s) => shows(g.group, s.key)) }))
    .filter((g) => g.settings.length > 0);
}

/** The warnings that have no control in the open drawer. */
export function warningsElsewhere(warnings: SafetyFinding[], groups: SettingGroup[]): SafetyFinding[] {
  const keys = new Set(groups.flatMap((g) => g.settings.map((s) => s.key)));
  return warnings.filter((w) => !w.settings.some((key) => keys.has(key)));
}

function rangeWords(kind: SettingKind & { type: "number" }): string {
  return `use ${kind.whole ? "a whole number" : "a number"} from ${kind.min} to ${kind.max}.`;
}

/** The fields whose text the form keeps, so a half-typed number survives an AI change. */
export interface TypedFields {
  text: (key: string) => string | undefined;
  invalid: (key: string) => boolean;
  type: (key: OverrideKey, text: string) => void;
  owns: (key: string) => key is OverrideKey;
}

function NumberInput({ id, spec, kind, setting, typed, describedBy, onEdit }: {
  id: string;
  spec: Spec;
  kind: SettingKind & { type: "number" };
  setting: SettingState | undefined;
  typed: TypedFields;
  describedBy?: string;
  onEdit: (value: SettingValue | null) => void;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const { key } = spec;
  const owned = typed.owns(key);
  const own = setting && setting.source !== "preset" && setting.value !== null ? String(setting.value) : "";
  const text = owned ? (typed.text(key) ?? "") : (draft ?? own);
  const read = (value: string) => {
    const n = Number(value);
    return value.trim() !== "" && Number.isFinite(n) && n >= kind.min && n <= kind.max && (!kind.whole || Number.isInteger(n)) ? n : null;
  };
  const wrong = owned ? typed.invalid(key) : draft !== null && draft.trim() !== "" && read(draft) === null;
  const base = setting?.source === "preset" ? setting.value : setting?.preset;
  return (
    <>
      <input id={id} type="number" min={kind.min} max={kind.max} step={kind.whole ? 1 : "any"}
        placeholder={typeof base === "number" ? String(base) : "From preset"} value={text}
        aria-invalid={wrong} aria-describedby={describedBy}
        onChange={(event) => {
          const next = event.target.value;
          if (owned) {
            typed.type(key, next);
            return;
          }
          setDraft(next);
          const value = read(next);
          if (value !== null) onEdit(value);
          else if (next.trim() === "" && !event.target.validity.badInput) onEdit(null);
        }}
        onBlur={() => setDraft(null)} />
      {wrong && <p role="alert">{`${unitLabel(spec)}: ${rangeWords(kind)}`}</p>}
    </>
  );
}

function ColorBands({ value, filaments, onEdit }: {
  value: SettingValue | null;
  filaments: number;
  onEdit: (value: SettingValue | null) => void;
}) {
  const bands = Array.isArray(value) ? value : [];
  const set = (next: typeof bands) => onEdit(next.length > 0 ? next : null);
  return (
    <div className="setting-bands">
      {bands.map((band, i) => (
        <div key={i} className="slice-row">
          <label className="slice-field">
            <span>From height (mm)</span>
            <input type="number" min={0} step="any" value={band.z} onChange={(event) => {
              const z = Number(event.target.value);
              if (event.target.value !== "" && z >= 0) set(bands.map((b, at) => (at === i ? { ...b, z } : b)));
            }} />
          </label>
          <label className="slice-field">
            <span>Use filament</span>
            <select value={band.filament} onChange={(event) => set(bands.map((b, at) => (at === i ? { ...b, filament: Number(event.target.value) } : b)))}>
              {Array.from({ length: Math.max(filaments, band.filament) }, (_, n) => <option key={n} value={n + 1}>{n + 1}</option>)}
            </select>
          </label>
          <button type="button" className="quiet" aria-label={`Remove color change ${i + 1}`} onClick={() => set(bands.filter((_, at) => at !== i))}>Remove</button>
        </div>
      ))}
      <button type="button" disabled={filaments < 2} title={filaments < 2 ? "Add a second filament first." : undefined}
        onClick={() => set([...bands, nextBand(bands, filaments)])}>
        Add color change
      </button>
    </div>
  );
}

function unitLabel({ label, kind }: Spec): string {
  return kind.type === "number" && kind.unit ? `${label} (${kind.unit})` : label;
}

function Setting({ spec, setting, warnings, typed, filaments, onEdit, onRevert, onFix }: {
  spec: Spec;
  setting: SettingState | undefined;
  warnings: SafetyFinding[];
  typed: TypedFields;
  filaments: number;
  onEdit: (key: string, value: SettingValue | null) => void;
  onRevert: Revert;
  onFix: (rule: string) => void;
}) {
  const id = useId();
  const { key, kind } = spec;
  const value = setting?.value ?? null;
  const noteId = warnings.length > 0 ? `${id}-warning` : undefined;
  const edit = (next: SettingValue | null) => onEdit(key, next);
  const Label = kind.type === "bands" ? "span" : "label";
  return (
    <div className="setting" data-kind={kind.type} data-unsafe={warnings.length > 0 || undefined}>
      <div className="setting-head">
        <Label {...(kind.type === "bands" ? {} : { htmlFor: id })}>{unitLabel(spec)}</Label>
        <SettingSource setting={setting} onRevert={onRevert} />
      </div>
      {kind.type === "number" && (
        <NumberInput id={id} spec={spec} kind={kind} setting={setting} typed={typed} describedBy={noteId} onEdit={edit} />
      )}
      {kind.type === "toggle" && (
        <input id={id} type="checkbox" checked={value === true} aria-describedby={noteId} onChange={(event) => edit(event.target.checked)} />
      )}
      {kind.type === "choice" && (
        <select id={id} value={typeof value === "string" ? value : ""} aria-describedby={noteId}
          onChange={(event) => edit(event.target.value === "" ? null : event.target.value)}>
          <option value="">From preset</option>
          {kind.choices.map((c) => <option key={c.value} value={c.value}>{c.label}</option>)}
        </select>
      )}
      {kind.type === "bands" && <ColorBands value={value} filaments={filaments} onEdit={edit} />}
      {warnings.length > 0 && (
        <div id={noteId} className="setting-warnings">
          {warnings.map((w) => <SafetyWarning key={w.rule + w.message} finding={w} onFix={onFix} />)}
        </div>
      )}
    </div>
  );
}

/** Every setting in its group, for people who want to work beside the AI. */
export function AdvancedSettingsDrawer({
  open, onOpen, groups, settings, warnings, typed, filaments, changed, canClear, onEdit, onRevert, onFix, onClear, children,
}: {
  open: boolean;
  onOpen: (open: boolean) => void;
  groups: SettingGroup[];
  settings: SettingState[];
  warnings: SafetyFinding[];
  typed: TypedFields;
  filaments: number;
  /** How many settings the person changed. */
  changed: number;
  /** Whether Clear overrides is enabled. Defaults to `changed > 0`. */
  canClear?: boolean;
  onEdit: (key: string, value: SettingValue | null) => void;
  onRevert: Revert;
  onFix: (rule: string) => void;
  onClear: () => void;
  /** The base profile, above the groups. */
  children?: ReactNode;
}) {
  // A group with a warning opens by itself until the person closes it.
  const [folds, setFolds] = useState<Readonly<Record<string, boolean>>>({});
  const byKey = new Map(settings.map((s) => [s.key, s]));
  const listed = new Set(groups.flatMap((g) => g.settings.map((s) => s.key)));
  /** A warning about several settings is said once, at the first one here. */
  const warningsAt = (key: string) => warnings.filter((w) => w.settings.find((k) => listed.has(k)) === key);
  return (
    <details className="advanced" open={open} onToggle={(event) => onOpen(event.currentTarget.open)}>
      <summary>
        <span>Advanced settings</span>
        {changed > 0 && <span className="setting-pill" data-source="user">{changed} custom</span>}
      </summary>
      <div className="advanced-body">
        <div className="advanced-intro">
          <p className="slice-note">Gray values come from the preset. Anything you change stays yours, and the AI works around it.</p>
          <button type="button" className="quiet" disabled={!(canClear ?? changed > 0)} onClick={onClear}>Clear overrides</button>
        </div>
        {children}
        {groups.map((group) => {
          const unsafe = group.settings.some((s) => warningsAt(s.key).length > 0);
          const own = group.settings.filter((s) => byKey.get(s.key)?.source === "user").length;
          const ai = group.settings.filter((s) => byKey.get(s.key)?.source === "ai").length;
          const shown = folds[group.group] ?? unsafe;
          return (
            <details key={group.group} className="advanced-group" open={shown}
              onToggle={(event) => {
                const next = event.currentTarget.open;
                if (next !== shown) setFolds((now) => ({ ...now, [group.group]: next }));
              }}>
              <summary>
                <span>{group.label}</span>
                {unsafe && <span className="setting-pill" data-source="unsafe">Check</span>}
                {ai > 0 && <span className="setting-pill" data-source="ai">{ai} AI</span>}
                {own > 0 && <span className="setting-pill" data-source="user">{own} custom</span>}
              </summary>
              <div className="advanced-grid">
                {group.settings.map((spec) => (
                  <Setting key={spec.key} spec={spec} setting={byKey.get(spec.key)}
                    warnings={warningsAt(spec.key)}
                    typed={typed} filaments={filaments} onEdit={onEdit} onRevert={onRevert} onFix={onFix} />
                ))}
              </div>
            </details>
          );
        })}
      </div>
    </details>
  );
}
