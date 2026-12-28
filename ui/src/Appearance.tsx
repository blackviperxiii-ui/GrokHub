import { useEffect, useRef } from "react";
import { setTheme, type Theme } from "./api";
import { LookRows } from "./AutoSetup";
import { PRODUCT_NAME } from "./brand";
import { useSettingSave, type SettingToast } from "./features/settings/useSettingSave";
import { ToastStack } from "./features/toasts/ToastStack";
import { applyTheme } from "./theme";

export const APPEARANCE_NOTE = `System follows your computer. Ops Dark, OLED Black and Soft Charcoal are the ${PRODUCT_NAME} dark themes.`;

const CHOICES: { value: Theme; label: string }[] = [
  { value: "system", label: "System" },
  { value: "ops-dark", label: "Ops Dark" },
  { value: "oled-black", label: "OLED Black" },
  { value: "soft-charcoal", label: "Soft Charcoal" },
  { value: "light", label: "Light" },
];

/** Settings → Appearance. A pick shows at once and is saved in shell.json. */
function displayTheme(theme: Theme): Theme {
  return theme === "dark" ? "ops-dark" : theme;
}

export function Appearance({
  theme,
  textSize = false,
  onSaved,
  onToast,
}: {
  theme: Theme;
  /** Text size, reduce motion and Objectives beside chat (auto setup's), on a desktop. */
  textSize?: boolean;
  onSaved: (theme: Theme) => void;
  onToast?: SettingToast;
}) {
  const shown = displayTheme(theme);
  const { error, localNotices, runSave } = useSettingSave(onToast);
  const seqRef = useRef(0);
  const committedRef = useRef(theme);
  useEffect(() => {
    committedRef.current = theme;
  }, [theme]);

  async function choose(next: Theme) {
    const seq = ++seqRef.current;
    applyTheme(next);
    const saved = await runSave("Theme saved", () => setTheme(next));
    if (seq !== seqRef.current) return;
    if (saved) {
      committedRef.current = saved.theme;
      onSaved(saved.theme);
    } else {
      applyTheme(committedRef.current);
    }
  }

  return (
    <div className="appearance" role="group" aria-label="Appearance">
      <div className="settings-cards">
        <div className="settings-group">
          <h2>Theme</h2>
          <p className="note">{APPEARANCE_NOTE}</p>
          <div className="chip-group" role="group" aria-label="Theme">
            {CHOICES.map((c) => (
              <button
                key={c.value}
                type="button"
                className="chip"
                aria-pressed={shown === c.value}
                onClick={() => void choose(c.value)}
              >
                <span className="theme-swatch" data-swatch={c.value} aria-hidden="true">
                  <i />
                  <i />
                </span>
                {c.label}
              </button>
            ))}
          </div>
          {error && (
            <p className="note warn" role="alert">
              {error}
            </p>
          )}
        </div>
        {textSize && <LookRows />}
      </div>
      {!onToast && <ToastStack notices={localNotices} onAction={() => {}} />}
    </div>
  );
}
