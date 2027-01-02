import { useEffect, useRef, useState } from "react";
import { Plus, Reply } from "lucide-react";
import type { ReactionEntry } from "../../api";
import "./EmojiPicker.css";

export const QUICK_REACTIONS = ["🔥", "❤️", "👍", "😂", "🤔", "👎", "😡"] as const;

export interface EmojiItem {
  emoji: string;
  name: string;
  keywords: string;
}

export const EMOJI_CATALOG: EmojiItem[] = [
  { emoji: "🔥", name: "fire", keywords: "hot lit flame burn" },
  { emoji: "❤️", name: "red heart", keywords: "love like favorite" },
  { emoji: "👍", name: "thumbs up", keywords: "yes ok approve good plus" },
  { emoji: "😂", name: "tears of joy", keywords: "laugh funny lol haha" },
  { emoji: "🤔", name: "thinking", keywords: "hmm wonder question ponder" },
  { emoji: "👎", name: "thumbs down", keywords: "no dislike bad minus" },
  { emoji: "😡", name: "enraged", keywords: "angry mad frustrated" },
  { emoji: "🚀", name: "rocket", keywords: "launch ship fast deploy" },
  { emoji: "✨", name: "sparkles", keywords: "magic clean nice shine" },
  { emoji: "🎉", name: "party popper", keywords: "celebrate congrats win" },
  { emoji: "💯", name: "hundred points", keywords: "perfect agree 100" },
  { emoji: "👏", name: "clapping hands", keywords: "bravo applause nice" },
  { emoji: "🙏", name: "folded hands", keywords: "please thanks grateful" },
  { emoji: "👀", name: "eyes", keywords: "look watch see review" },
  { emoji: "🤯", name: "exploding head", keywords: "mind blown amazed shocked" },
  { emoji: "🥳", name: "partying face", keywords: "celebrate birthday fun" },
  { emoji: "😎", name: "smiling sunglasses", keywords: "cool chill awesome" },
  { emoji: "🥹", name: "holding back tears", keywords: "touched sweet wholesome" },
  { emoji: "😭", name: "loudly crying", keywords: "sad sob funny cry" },
  { emoji: "😅", name: "grinning sweat", keywords: "phew awkward relief" },
  { emoji: "🤝", name: "handshake", keywords: "deal agree team" },
  { emoji: "💪", name: "flexed biceps", keywords: "strong power muscle" },
  { emoji: "✅", name: "check mark", keywords: "done verified pass ok" },
  { emoji: "❌", name: "cross mark", keywords: "wrong fail stop cancel" },
  { emoji: "⚠️", name: "warning", keywords: "caution alert issue" },
  { emoji: "💡", name: "light bulb", keywords: "idea insight tip" },
  { emoji: "🐛", name: "bug", keywords: "issue defect error" },
  { emoji: "🔧", name: "wrench", keywords: "fix tool config repair" },
  { emoji: "⚡", name: "high voltage", keywords: "fast zap lightning speed" },
  { emoji: "🧠", name: "brain", keywords: "smart think ai logic" },
  { emoji: "📌", name: "pushpin", keywords: "pin save bookmark" },
  { emoji: "🔍", name: "magnifying glass", keywords: "search find inspect" },
  { emoji: "🎯", name: "bullseye", keywords: "target exact hit goal" },
  { emoji: "🏆", name: "trophy", keywords: "winner first prize" },
  { emoji: "🌟", name: "glowing star", keywords: "star awesome bright" },
  { emoji: "☕", name: "hot beverage", keywords: "coffee tea break" },
  { emoji: "🙌", name: "raising hands", keywords: "hooray celebrate praise" },
  { emoji: "🫡", name: "saluting face", keywords: "respect aye aye sir" },
  { emoji: "🤷", name: "shrug", keywords: "idk maybe dunno" },
  { emoji: "💎", name: "gem stone", keywords: "diamond rare value" },
];

export function filterEmojis(query: string): EmojiItem[] {
  const q = query.trim().toLowerCase();
  if (!q) return EMOJI_CATALOG;
  return EMOJI_CATALOG.filter(
    (entry) => entry.name.includes(q) || entry.keywords.includes(q) || entry.emoji === q,
  );
}

export function FullEmojiPicker({
  onPick,
  onClose,
}: {
  onPick: (emoji: string) => void;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  const matches = filterEmojis(query);

  return (
    <div
      className="emoji-picker-popover"
      role="dialog"
      aria-label="Searchable emoji picker"
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.stopPropagation();
          onClose();
        }
      }}
    >
      <input
        type="search"
        className="emoji-picker-search"
        aria-label="Search emojis"
        placeholder="Search emojis..."
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        autoFocus
      />
      <div className="emoji-picker-grid" role="listbox" aria-label="Emoji results">
        {matches.length > 0 ? (
          matches.map((entry) => (
            <button
              key={entry.emoji}
              type="button"
              className="emoji-picker-item"
              aria-label={`React with ${entry.name} ${entry.emoji}`}
              title={entry.name}
              onClick={() => {
                onPick(entry.emoji);
                onClose();
              }}
            >
              {entry.emoji}
            </button>
          ))
        ) : (
          <span className="emoji-picker-empty">No matching emojis</span>
        )}
      </div>
    </div>
  );
}

export const REGEN_DIRECTIONS = [
  { id: "shorter", label: "Shorter" },
  { id: "more_direct", label: "More direct" },
  { id: "deeper", label: "Deeper" },
  { id: "different_angle", label: "Different angle" },
] as const;

export type RegenDirectionId = (typeof REGEN_DIRECTIONS)[number]["id"];

export function MessageActionBar({
  activeEmojis,
  onReply,
  onToggleReaction,
  onCopy,
  onCopyThoughts,
  onRegenerate,
}: {
  activeEmojis: string[];
  onReply: () => void;
  onToggleReaction: (emoji: string) => void;
  onCopy?: () => void;
  /** Offered when the reply has thoughts to copy with it. */
  onCopyThoughts?: () => void;
  onRegenerate?: (direction?: RegenDirectionId) => void;
}) {
  const [pickerOpen, setPickerOpen] = useState(false);
  const [regenOpen, setRegenOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!pickerOpen && !regenOpen) return;
    const onPointerDown = (event: PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        setPickerOpen(false);
        setRegenOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    return () => document.removeEventListener("pointerdown", onPointerDown);
  }, [pickerOpen, regenOpen]);

  return (
    <div
      ref={rootRef}
      className={`msg-actions${pickerOpen || regenOpen ? " picker-open" : ""}`}
    >
      <button
        type="button"
        className="msg-action-btn msg-reply-btn"
        aria-label="Reply to message"
        title="Reply"
        onClick={onReply}
      >
        <Reply size={14} strokeWidth={1.8} aria-hidden />
        Reply
      </button>
      {onCopy && (
        <button
          type="button"
          className="msg-action-btn"
          aria-label="Copy reply"
          title="Copy"
          onClick={onCopy}
        >
          Copy
        </button>
      )}
      {onCopyThoughts && (
        <button type="button" className="msg-action-btn" onClick={onCopyThoughts}>
          Copy with thoughts
        </button>
      )}
      {onRegenerate && (
        <div className="msg-regen" role="group" aria-label="Regenerate">
          <button
            type="button"
            className="msg-action-btn"
            aria-label="Regenerate reply"
            title="Regenerate"
            aria-expanded={regenOpen}
            onClick={() => {
              setRegenOpen((open) => !open);
              setPickerOpen(false);
            }}
          >
            Regenerate
          </button>
          {regenOpen && (
            <div className="msg-regen-chips" role="listbox" aria-label="Regenerate direction">
              <button
                type="button"
                className="chip"
                onClick={() => {
                  onRegenerate();
                  setRegenOpen(false);
                }}
              >
                Try again
              </button>
              {REGEN_DIRECTIONS.map((chip) => (
                <button
                  key={chip.id}
                  type="button"
                  className="chip"
                  onClick={() => {
                    onRegenerate(chip.id);
                    setRegenOpen(false);
                  }}
                >
                  {chip.label}
                </button>
              ))}
            </div>
          )}
        </div>
      )}
      <div className="msg-quick-emojis" role="group" aria-label="Quick reactions">
        {QUICK_REACTIONS.map((emoji) => {
          const active = activeEmojis.includes(emoji);
          return (
            <button
              key={emoji}
              type="button"
              className={`msg-emoji-quick${active ? " active" : ""}`}
              aria-label={`React ${emoji}`}
              aria-pressed={active}
              onClick={() => onToggleReaction(emoji)}
            >
              {emoji}
            </button>
          );
        })}
        <button
          type="button"
          className="msg-emoji-more"
          aria-label="More emojis"
          aria-expanded={pickerOpen}
          title="More emojis"
          onClick={() => {
            setPickerOpen((open) => !open);
            setRegenOpen(false);
          }}
        >
          <Plus size={14} strokeWidth={1.8} aria-hidden />
        </button>
      </div>
      {pickerOpen && (
        <FullEmojiPicker
          onPick={(emoji) => onToggleReaction(emoji)}
          onClose={() => setPickerOpen(false)}
        />
      )}
    </div>
  );
}

export function ReactionPills({
  reactions,
  onToggleReaction,
}: {
  reactions?: ReactionEntry[];
  onToggleReaction: (emoji: string) => void;
}) {
  if (!reactions || reactions.length === 0) return null;
  const grouped = new Map<string, { count: number; detail?: string }>();
  for (const r of reactions) {
    const prev = grouped.get(r.emoji);
    const meta = [r.model, r.route].filter(Boolean).join(" · ");
    grouped.set(r.emoji, {
      count: (prev?.count ?? 0) + 1,
      detail: prev?.detail ?? (meta || undefined),
    });
  }
  return (
    <div className="reaction-pills" role="group" aria-label="Message reactions">
      {Array.from(grouped.entries()).map(([emoji, info]) => (
        <button
          key={emoji}
          type="button"
          className="reaction-pill"
          aria-label={`Remove reaction ${emoji}`}
          aria-pressed={true}
          title={info.detail ? `${emoji} (${info.detail})` : `Tap to remove ${emoji}`}
          onClick={() => onToggleReaction(emoji)}
        >
          <span>{emoji}</span>
          {info.count > 1 && <span className="reaction-count">{info.count}</span>}
        </button>
      ))}
    </div>
  );
}
