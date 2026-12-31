import { useEffect, useState, type FormEvent } from "react";
import { getCustomChips, setCustomChips, type CustomChip } from "../../api";
import { Toggle } from "../../Toggle";

export const CUSTOM_CHIPS_NOTE =
  "Pinned chips always show in the composer suggestion row. Others compete with learned suggestions. Managed here, never as a card in Chat.";

function newId(): string {
  return `c${Date.now().toString(36)}`;
}

/** Settings → Behavior: create, pin, and remove custom quick chips. */
export function CustomChipsEditor({
  readOnly = false,
  onSaved,
}: {
  readOnly?: boolean;
  onSaved?: (msg: string) => void;
}) {
  const [chips, setChips] = useState<CustomChip[]>([]);
  const [label, setLabel] = useState("");
  const [value, setValue] = useState("");
  const [loaded, setLoaded] = useState(false);

  useEffect(() => {
    let live = true;
    void getCustomChips().then(
      (list) => {
        if (live) {
          setChips(list);
          setLoaded(true);
        }
      },
      () => {
        if (live) setLoaded(true);
      },
    );
    return () => {
      live = false;
    };
  }, []);

  async function save(next: CustomChip[], done: string) {
    setChips(next);
    try {
      const saved = await setCustomChips(next);
      setChips(saved);
      onSaved?.(done);
    } catch {
      onSaved?.("Could not save custom chips");
    }
  }

  function add(event: FormEvent) {
    event.preventDefault();
    const nextLabel = label.trim();
    const nextValue = value.trim() || nextLabel;
    if (!nextLabel) return;
    const chip: CustomChip = { id: newId(), label: nextLabel, value: nextValue, pinned: true };
    setLabel("");
    setValue("");
    void save([...chips, chip], "Custom chip saved");
  }

  if (!loaded) return null;

  if (readOnly) {
    return (
      <dl aria-label="Custom chips">
        <dt>Custom chips</dt>
        <dd>{chips.length === 0 ? "None" : chips.map((c) => c.label).join(", ")}</dd>
      </dl>
    );
  }

  return (
    <div className="custom-chips-editor" role="group" aria-label="Custom chips">
      <h3 className="settings-subhead">Custom chips</h3>
      <p className="note">{CUSTOM_CHIPS_NOTE}</p>
      {chips.length > 0 && (
        <ul className="custom-chips-list">
          {chips.map((chip) => (
            <li key={chip.id} className="custom-chips-row">
              <span className="custom-chips-label">{chip.label}</span>
              <Toggle
                checked={chip.pinned}
                onChange={(pinned) =>
                  void save(
                    chips.map((c) => (c.id === chip.id ? { ...c, pinned } : c)),
                    pinned ? "Chip pinned" : "Chip unpinned",
                  )
                }
              >
                Pin
              </Toggle>
              <button
                type="button"
                className="ghost"
                aria-label={`Remove ${chip.label}`}
                onClick={() => void save(chips.filter((c) => c.id !== chip.id), "Custom chip removed")}
              >
                Remove
              </button>
            </li>
          ))}
        </ul>
      )}
      <form className="custom-chips-add" onSubmit={add}>
        <label>
          Label
          <input value={label} onChange={(e) => setLabel(e.target.value)} maxLength={48} required />
        </label>
        <label>
          Text
          <input
            value={value}
            onChange={(e) => setValue(e.target.value)}
            maxLength={280}
            placeholder="Same as label if empty"
          />
        </label>
        <button type="submit" disabled={!label.trim()}>
          Add chip
        </button>
      </form>
    </div>
  );
}
