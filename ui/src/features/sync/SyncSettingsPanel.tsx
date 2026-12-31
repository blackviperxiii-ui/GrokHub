import { useCallback, useEffect, useState } from "react";
import { Toggle } from "../../Toggle";
import {
  ATTACHMENT_MAX_MB_STEPS,
  NEVER_SYNCED_LIST,
  getSyncSettings,
  setSyncAttachmentMaxMb,
  setSyncAutoDownloadAttachments,
  setSyncCategory,
  type SyncCategoryKey,
  type SyncSettings,
} from "./syncApi";
import "./Sync.css";

interface CategoryMeta {
  key: SyncCategoryKey;
  label: string;
  description: string;
  defaultOff?: boolean;
}

export const SYNC_CATEGORIES: CategoryMeta[] = [
  {
    key: "chats",
    label: "Chats",
    description: "Synced conversations (Main, scratch, and opted-out chats stay local).",
  },
  {
    key: "attachments",
    label: "Attachments",
    description: "Files attached to synced chats, bounded by the max size below.",
  },
  {
    key: "memory",
    label: "Memory",
    description: "Long-term memory graph, SOUL.md, and USER.md.",
  },
  {
    key: "skills",
    label: "Skills",
    description: "Verified user and app skills across paired devices.",
  },
  {
    key: "preferences",
    label: "Preferences",
    description: "Allowlisted appearance and behavior preferences.",
  },
  {
    key: "workboard",
    label: "Workboard & Open Loops",
    description: "Task cards, status updates, and open loop tracking.",
  },
  {
    key: "notifications",
    label: "Notifications",
    description: "Cross-device read state and actionable alerts.",
  },
  {
    key: "printLab",
    label: "Print Lab",
    description: "Projects and profiles (printer connections stay local).",
  },
  {
    key: "learning",
    label: "Learning",
    description: "Adaptive learning state captured from feedback.",
    defaultOff: true,
  },
  {
    key: "routines",
    label: "Routines",
    description: "Routine definitions (copies created by conflict resolution start disabled).",
    defaultOff: true,
  },
  {
    key: "savedLocations",
    label: "Saved Locations",
    description: "Saved personal places and address book entries.",
    defaultOff: true,
  },
];

export const CATEGORY_OFF_HELPER =
  "Syncing is off for this category. Existing copies on other devices remain until you turn it back on.";

function stepIndexForMb(mb: number): number {
  let best = 0;
  let bestDist = Infinity;
  for (let i = 0; i < ATTACHMENT_MAX_MB_STEPS.length; i += 1) {
    const dist = Math.abs(ATTACHMENT_MAX_MB_STEPS[i] - mb);
    if (dist < bestDist) {
      bestDist = dist;
      best = i;
    }
  }
  return best;
}

/**
 * "What syncs" section: 11 category toggles (zero confirmation modals),
 * discrete attachment max-size slider (1..128 MB, default 8 MB), separate
 * auto-download toggle, and read-only "Never synced" list.
 */
export function SyncSettingsPanel({
  shown = true,
  onChanged,
  onGlobalError,
}: {
  shown?: boolean;
  onChanged?: () => void;
  onGlobalError?: (err: unknown) => void;
}) {
  const [settings, setSettings] = useState<SyncSettings | null>(null);
  const [pendingKey, setPendingKey] = useState<string | null>(null);

  const load = useCallback(() => {
    if (!shown) return;
    Promise.resolve()
      .then(() => getSyncSettings())
      .then(
        (next) => {
          if (next) setSettings(next);
        },
        (err) => onGlobalError?.(err),
      );
  }, [shown, onGlobalError]);

  useEffect(() => {
    load();
  }, [load]);

  async function toggleCategory(key: SyncCategoryKey, on: boolean) {
    setPendingKey(`cat:${key}`);
    try {
      const next = await setSyncCategory(key, on);
      setSettings(next);
      onChanged?.();
    } catch (err) {
      onGlobalError?.(err);
    } finally {
      setPendingKey(null);
    }
  }

  async function changeMaxMb(stepIdx: number) {
    const mb = ATTACHMENT_MAX_MB_STEPS[stepIdx] ?? 8;
    setPendingKey("maxMb");
    try {
      const next = await setSyncAttachmentMaxMb(mb);
      setSettings(next);
      onChanged?.();
    } catch (err) {
      onGlobalError?.(err);
    } finally {
      setPendingKey(null);
    }
  }

  async function toggleAutoDownload(on: boolean) {
    setPendingKey("autoDownload");
    try {
      const next = await setSyncAutoDownloadAttachments(on);
      setSettings(next);
      onChanged?.();
    } catch (err) {
      onGlobalError?.(err);
    } finally {
      setPendingKey(null);
    }
  }

  if (!settings) return null;

  const sliderIndex = stepIndexForMb(settings.attachmentMaxMb);

  return (
    <div className="sync-settings-panel" aria-label="What syncs">
      <div className="sync-category-grid" role="group" aria-label="Sync categories">
        {SYNC_CATEGORIES.map((cat) => {
          const enabled = settings.categories[cat.key];
          return (
            <div key={cat.key} className="sync-category-card">
              <Toggle
                checked={enabled}
                disabled={pendingKey === `cat:${cat.key}`}
                ariaLabel={`Sync ${cat.label}`}
                onChange={(on) => void toggleCategory(cat.key, on)}
              >
                {cat.label}
              </Toggle>
              <p className="sync-category-help">{cat.description}</p>
              {!enabled && <p className="sync-category-help">{CATEGORY_OFF_HELPER}</p>}
            </div>
          );
        })}
      </div>

      <div className="sync-attachment-card" aria-label="Attachment sync limits">
        <div className="sync-slider-head">
          <label htmlFor="sync-attachment-max-slider">Maximum attachment size per file</label>
          <span className="sync-slider-value" data-testid="attachment-max-value">
            {settings.attachmentMaxMb} MB
          </span>
        </div>
        <input
          id="sync-attachment-max-slider"
          type="range"
          className="sync-slider"
          min={0}
          max={ATTACHMENT_MAX_MB_STEPS.length - 1}
          step={1}
          value={sliderIndex}
          disabled={pendingKey === "maxMb"}
          aria-label="Maximum attachment size"
          aria-valuetext={`${settings.attachmentMaxMb} MB`}
          onChange={(e) => void changeMaxMb(Number(e.target.value))}
        />
        <div className="sync-slider-ticks" aria-hidden="true">
          {ATTACHMENT_MAX_MB_STEPS.map((mb) => (
            <span key={mb}>{mb}</span>
          ))}
        </div>
        <Toggle
          checked={settings.autoDownloadAttachments}
          disabled={pendingKey === "autoDownload"}
          ariaLabel="Download attachments automatically"
          onChange={(on) => void toggleAutoDownload(on)}
        >
          Download attachments automatically
        </Toggle>
      </div>

      <div aria-label="Never synced">
        <h3>Never synced</h3>
        <ul className="sync-never-list">
          {NEVER_SYNCED_LIST.map((item) => (
            <li key={item.id} className="sync-never-item">
              <span className="sync-never-label">{item.label}</span>
              <span className="sync-never-reason">{item.reason}</span>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
