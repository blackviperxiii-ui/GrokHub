import type { HomeCatalog, HomeTile, SlotSize } from "../../api";
import { semanticTagTone, TileIcon } from "./tileVisuals";

type CatalogModule = HomeCatalog["modules"][number];

interface SampleSpec {
  metric: string;
  caption: string;
  tag?: string;
  rows: readonly [string, string][];
  progress?: number;
}

const SAMPLES: Record<string, SampleSpec> = {
  pc_loadout: { metric: "92", caption: "Health score", tag: "LIVE", progress: 92, rows: [["GPU", "48°C"], ["RAM", "14 / 32 GB"]] },
  speeds: { metric: "420 Mbps", caption: "Down · 18 ms ping", tag: "LIVE", rows: [["Upload", "190 Mbps"], ["Jitter", "2 ms"]] },
  frame_rate: { metric: "144 FPS", caption: "Display rate", tag: "LIVE", rows: [["1% low", "118 FPS"], ["VRR", "On"]] },
  storage: { metric: "612 GB", caption: "Free across 2 drives", progress: 58, rows: [["NVMe", "410 GB"], ["Cache", "8.2 GB"]] },
  updates: { metric: "3 pending", caption: "OS & GPU drivers", tag: "Pending", rows: [["Kernel", "Ready"], ["GPU", "Available"]] },
  game_mode: { metric: "Balanced", caption: "Quiet profile active", tag: "OK", rows: [["GPU busy", "12%"], ["Power", "Auto"]] },
  audio_check: { metric: "Ready", caption: "Mic & headset active", tag: "LIVE", rows: [["Input", "-18 dB"], ["Output", "72%"]] },
  systems_brief: { metric: "Weekly", caption: "Systems look healthy", tag: "Info", rows: [["Uptime", "4d 6h"], ["Warnings", "0"]] },
  connection: { metric: "Connected", caption: "Local model ready", tag: "LIVE", rows: [["Mode", "Local"], ["Latency", "12 ms"]] },
  up_next: { metric: "3 games", caption: "Ready to launch", rows: [["Portal 2", "Installed"], ["Hades", "Installed"]] },
  now_playing: { metric: "2h 15m", caption: "This week", tag: "Info", rows: [["Session", "Idle"], ["Last", "Yesterday"]] },
  game_library: { metric: "48 games", caption: "Across 2 stores", rows: [["Installed", "14"], ["Recent", "4"]] },
  objectives: { metric: "3 / 4", caption: "Today's goals", tag: "LIVE", progress: 75, rows: [["Ship Home 7", "Done"], ["Run checks", "Next"]] },
  streak: { metric: "7 days", caption: "Current streak", tag: "LIVE", progress: 70, rows: [["Level", "5"], ["XP today", "120"]] },
  achievements: { metric: "24 unlocked", caption: "2 new this week", tag: "Info", rows: [["Progress", "64%"], ["Latest", "Streak 7"]] },
  coach_tip: { metric: "Tip", caption: "Lower shadow quality for +15% FPS", rows: [["Impact", "High"], ["Cost", "Low"]] },
  patch_notes: { metric: "2 notes", caption: "Updated today", tag: "Info", rows: [["Main game", "v2.4"], ["Co-op", "Hotfix"]] },
  deals: { metric: "3 deals", caption: "Wishlist discounts", tag: "Info", rows: [["Top drop", "-60%"], ["Ending", "2 days"]] },
  what_to_play: { metric: "30 min", caption: "Quick pick ready", rows: [["Match", "94%"], ["Genre", "Action"]] },
  usage: { metric: "38%", caption: "Today's budget cap", tag: "LIVE", progress: 38, rows: [["Local", "74%"], ["Cloud", "26%"]] },
  local_ai: { metric: "Ready", caption: "On-device model loaded", tag: "LIVE", progress: 44, rows: [["VRAM", "5.3 GB"], ["Queue", "0"]] },
  personality: { metric: "Active", caption: "Adaptive companion tone", tag: "LIVE", rows: [["Style", "Direct"], ["Memory", "On"]] },
  playbooks: { metric: "4 saved", caption: "Last run 2h ago", rows: [["Focus", "Ready"], ["Cleanup", "Ready"]] },
  recent_chats: { metric: "3 threads", caption: "Latest conversations", rows: [["Home UI", "2m ago"], ["Print Lab", "1h ago"]] },
  automations: { metric: "5 on", caption: "Next run at 09:00", tag: "LIVE", rows: [["Backup", "OK"], ["Digest", "09:00"]] },
  decisions: { metric: "1 waiting", caption: "Approval needed", tag: "Pending", rows: [["Priority", "Normal"], ["Age", "4m"]] },
  squad: { metric: "2 online", caption: "Friends active now", tag: "LIVE", rows: [["In game", "1"], ["Idle", "1"]] },
  clips: { metric: "6 clips", caption: "Latest captured today", rows: [["Last", "00:34"], ["Size", "180 MB"]] },
  stream_check: { metric: "Ready", caption: "Mic · scene · upload", tag: "LIVE", rows: [["Bitrate", "6000"], ["Drop", "0%"]] },
  pulse: { metric: "4 new", caption: "Ranked feed & ideas", tag: "Info", rows: [["Posts", "3"], ["Ideas", "1"]] },
  daily_drop: { metric: "Today", caption: "Curated daily pick", tag: "Info", rows: [["Fresh", "1 item"], ["Type", "Guide"]] },
  workboard: { metric: "2 active", caption: "In progress now", tag: "LIVE", rows: [["Blocked", "0"], ["Done", "6"]] },
  journal: { metric: "12 notes", caption: "Experiments backlog", rows: [["Open", "4"], ["Recent", "Today"]] },
  tonight: { metric: "1 event", caption: "Starts at 20:00", tag: "Info", rows: [["Type", "Session"], ["RSVPs", "3"]] },
  session_timer: { metric: "00:45", caption: "Break nudge at 01:00", tag: "LIVE", progress: 75, rows: [["Elapsed", "45m"], ["Rest", "15m left"]] },
  hype_line: { metric: "Daily", caption: "Clean code ships faster.", rows: [["Tone", "Focused"], ["Mode", "Active"]] },
};

function liveSummary(tile: HomeTile | undefined): SampleSpec | null {
  if (!tile) return null;
  if (tile.kind === "view") {
    return {
      metric: tile.view.text.big || "—",
      caption: tile.view.text.caption,
      ...(tile.view.tag ? { tag: tile.view.tag } : {}),
      ...(tile.view.progress !== null ? { progress: tile.view.progress } : {}),
      rows: tile.view.rows.slice(0, 2).map((r) => [r.label, r.value]),
    };
  }
  if (tile.kind === "objectives") {
    const done = tile.today.filter((o) => o.done).length;
    const total = tile.today.length;
    return {
      metric: `${done} / ${total}`,
      caption: total > 0 ? "Today's objectives" : "No objectives yet",
      tag: total > 0 ? "LIVE" : undefined,
      progress: total > 0 ? Math.round((done / total) * 100) : 0,
      rows: tile.today.slice(0, 2).map((o) => [o.title, o.done ? "Done" : "Open"]),
    };
  }
  if (tile.kind === "streak") {
    return {
      metric: `Lv ${tile.xp.level}`,
      caption: `${tile.xp.week.inARow} day streak`,
      tag: "LIVE",
      progress: Math.round(tile.xp.frac * 100),
      rows: [["Today", `${tile.xp.today} XP`], ["Week", `${tile.xp.week.active}/${tile.xp.week.target}`]],
    };
  }
  if (tile.kind === "automations") {
    return {
      metric: `${tile.active} on`,
      caption: tile.next[0]?.name ?? "Nothing scheduled",
      tag: tile.active > 0 ? "LIVE" : undefined,
      rows: tile.next.slice(0, 2).map((a) => [a.name, a.summary]),
    };
  }
  return null;
}

/** Realistic mini-preview of a tile inside the Tiles Hub gallery, showing live
 * data when that module is already loaded on Home. */
export function TilePreview({
  module,
  size,
  liveTile,
}: {
  module: CatalogModule;
  size: SlotSize;
  liveTile?: HomeTile;
}) {
  const fromLive = liveSummary(liveTile);
  const spec = fromLive ?? SAMPLES[module.id] ?? {
    metric: "Ready",
    caption: module.category,
    rows: [],
  };
  const showRows = size !== "small" && spec.rows.length > 0;
  const tagTone = spec.tag ? semanticTagTone(spec.tag) : null;

  return (
    <div
      className={`tiles-hub-preview preview-${size}`}
      aria-label={fromLive ? `Live preview of ${module.name}` : `Preview of ${module.name}`}
    >
      <div className="tiles-hub-preview-head">
        <span className="tiles-hub-preview-title">
          <TileIcon moduleId={module.id} size={13} />
          <span>{module.name}</span>
        </span>
        {spec.tag && tagTone && (
          <span className={`home-tag tag-${tagTone}`}>
            {fromLive ? spec.tag : spec.tag}
          </span>
        )}
      </div>
      <div className="tiles-hub-preview-metric">{spec.metric}</div>
      <div className="tiles-hub-preview-caption">{spec.caption}</div>
      {size !== "small" && spec.progress !== undefined && (
        <span className="tiles-hub-preview-bar" aria-hidden="true">
          <span
            className="tiles-hub-preview-fill"
            style={{ width: `${Math.max(0, Math.min(100, spec.progress))}%` }}
          />
        </span>
      )}
      {showRows && (
        <div className="tiles-hub-preview-rows">
          {spec.rows.slice(0, size === "large" ? 2 : 1).map(([label, value]) => (
            <div key={label} className="tiles-hub-preview-row">
              <span>{label}</span>
              <span className="tiles-hub-preview-val">{value}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
