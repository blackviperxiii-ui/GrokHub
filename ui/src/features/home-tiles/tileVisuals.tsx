import {
  Activity,
  BarChart3,
  BookOpen,
  BrainCircuit,
  CalendarClock,
  Clapperboard,
  Cpu,
  Dices,
  Download,
  FileText,
  Flame,
  Gamepad2,
  Gauge,
  Gift,
  HardDrive,
  Joystick,
  Kanban,
  LayoutGrid,
  Library,
  Lightbulb,
  MessageSquare,
  Newspaper,
  NotebookPen,
  Play,
  Quote,
  Radio,
  ShieldAlert,
  Smartphone,
  Sparkles,
  Tag,
  Target,
  Timer,
  Trophy,
  Users,
  Volume2,
  Wifi,
  Workflow,
  Zap,
  type LucideIcon,
} from "lucide-react";

/** Named Lucide icon per Home catalog module id (all 36 modules + phone tile). */
const TILE_ICONS: Record<string, LucideIcon> = {
  pc_loadout: Cpu,
  speeds: Gauge,
  frame_rate: Activity,
  storage: HardDrive,
  updates: Download,
  game_mode: Gamepad2,
  audio_check: Volume2,
  systems_brief: FileText,
  connection: Wifi,
  up_next: Play,
  now_playing: Joystick,
  game_library: Library,
  objectives: Target,
  streak: Flame,
  achievements: Trophy,
  coach_tip: Lightbulb,
  patch_notes: Newspaper,
  deals: Tag,
  what_to_play: Dices,
  usage: BarChart3,
  local_ai: BrainCircuit,
  personality: Sparkles,
  playbooks: BookOpen,
  recent_chats: MessageSquare,
  automations: Workflow,
  decisions: ShieldAlert,
  squad: Users,
  clips: Clapperboard,
  stream_check: Radio,
  pulse: Zap,
  daily_drop: Gift,
  workboard: Kanban,
  journal: NotebookPen,
  tonight: CalendarClock,
  session_timer: Timer,
  hype_line: Quote,
  phone: Smartphone,
};

export function TileIcon({
  moduleId,
  size = 14,
  className = "home-tile-icon",
}: {
  moduleId: string;
  size?: number;
  className?: string;
}) {
  const Icon = TILE_ICONS[moduleId] ?? LayoutGrid;
  return (
    <Icon
      size={size}
      strokeWidth={1.85}
      aria-hidden="true"
      focusable={false}
      className={className}
    />
  );
}

export type TagTone = "live" | "warn" | "error" | "info";

/** Map a tile tag string (plus optional tile state / tone) to one of the four
 * semantic status pill tones: green LIVE, amber warning, red error, blue info. */
export function semanticTagTone(
  tag: string,
  state?: string,
  textTone?: string,
): TagTone {
  if (
    state === "error" ||
    textTone === "alert" ||
    /error|fail|offline|down|alert|critical|blocked|unreach/i.test(tag)
  ) {
    return "error";
  }
  if (/\blive\b|online|ready|active|connected|\bon\b|ok|running|healthy/i.test(tag)) {
    return "live";
  }
  if (
    textTone === "warn" ||
    state === "stale" ||
    /warn|stale|paused|degraded|pending|waiting|slow|low|beta|partial|setup|\boff\b|cached/i.test(
      tag,
    )
  ) {
    return "warn";
  }
  return "info";
}
