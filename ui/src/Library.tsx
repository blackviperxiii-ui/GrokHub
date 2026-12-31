import { useEffect, useEffectEvent, useRef, useState, type CSSProperties, type RefObject } from "react";
import { FileStack, Images } from "lucide-react";
import {
  battlenetCover,
  battlenetOpenFolder,
  battlenetPlay,
  chatMedia,
  chatPicture,
  chatPictureThumb,
  getBattlenet,
  getImagine,
  getLibrary,
  getMission,
  imagineCancel,
  imagineImage,
  imagineThumb,
  libraryCover,
  libraryPlay,
  listChatArtifacts,
  onWallNews,
  openChatArtifact,
  removeCreation,
  revealChatArtifact,
  saveChatMediaToLibrary,
  type BattlenetGame,
  type ChatArtifact,
  type CoverShape,
  type ImagineTile,
  type LibraryGame,
  type LibraryPage,
  type Mission,
} from "./api";
import { errorText } from "./errorText";
import { Lightbox } from "./features/chat/Lightbox";
import { copyText } from "./features/clipboard/copyText";
import { VirtualGrid, shouldVirtualize } from "./features/virtual-list";
import { FluidGrid, PageShell, SplitPane } from "./LayoutPrimitives";
import { useModalFocus } from "./ui";
import { GameCompanion, type CompanionTarget } from "./GameCompanion";
import { companionScreen } from "./games";
import { safeExternalUrl } from "./external";
import { inShell } from "./transport";
import { ModelArtifactPreview } from "./features/print-lab/ModelArtifactPreview";

export type LibraryTab =
  | "all"
  | "installed"
  | "backlog"
  | "onObjective"
  | "creations"
  | "artifacts";

export const TAB_LABELS: Record<LibraryTab, string> = {
  all: "All",
  installed: "Installed",
  backlog: "Backlog",
  onObjective: "On objective",
  creations: "Creations",
  artifacts: "Artifacts",
};
const TABS: LibraryTab[] = [
  "all",
  "installed",
  "backlog",
  "onObjective",
  "creations",
  "artifacts",
];

export const NO_STEAM = "Steam isn't installed on this computer, or its library folder wasn't found.";
export const NO_GAMES = "No Steam or Battle.net games are installed yet.";
export const NO_MATCH = "No games match.";
export const NO_OBJECTIVE = "No open mission names a game yet.";
export const GALLERY_PAGE_SIZE = 60;
export const CREATIONS_EMPTY =
  "Nothing saved yet. Images and videos you save from Chat, and living wall covers, show up here.";
export const ARTIFACTS_EMPTY =
  "Nothing from chats yet. Images, videos, files and links from every chat show up here.";
export const WALL_RETRY = "The wall cover didn't come. It tries again in 15 minutes.";
export function wallLine(title: string): string {
  return `New cover on the wall: ${title}`;
}
export function paintingLine(title: string): string {
  return `Painting a wall cover: ${title}`;
}

/** Search Artifacts by file name or chat title. */
export function filterArtifacts(items: ChatArtifact[], query: string): ChatArtifact[] {
  const q = query.trim().toLowerCase();
  if (!q) return items;
  return items.filter(
    (item) => item.name.toLowerCase().includes(q) || item.chatTitle.toLowerCase().includes(q),
  );
}

export function artifactKindLabel(kind: ChatArtifact["kind"]): string {
  switch (kind) {
    case "image":
      return "Image";
    case "video":
      return "Video";
    case "model3d":
      return "3D model";
    case "file":
      return "File";
    case "link":
      return "Link";
    default: {
      const _exhaustive: never = kind;
      return _exhaustive;
    }
  }
}

export type LibraryTile =
  | { kind: "steam"; game: LibraryGame }
  | { kind: "battlenet"; game: BattlenetGame };

export type LibraryPick = { kind: "steam"; appId: number } | { kind: "battlenet"; product: string };

export function tileKey(t: LibraryTile): string {
  return t.kind === "steam" ? `steam:${t.game.appId}` : `battlenet:${t.game.product}`;
}

export function tileName(t: LibraryTile): string {
  return t.game.name;
}

export function tileSeed(t: LibraryTile): number {
  return t.kind === "steam" ? t.game.appId : t.game.seed;
}

/** Open mission words a game can be named in (title + checklist). */
export function objectiveText(mission: Mission | null | undefined): string {
  if (!mission) return "";
  const lines = [mission.title];
  for (const step of mission.steps) {
    if (step.status !== "cancelled") lines.push(step.text);
  }
  return lines.join("\n");
}

/** Whether `text` names the game, ignoring case. */
export function namesGame(text: string, name: string): boolean {
  const n = name.trim().toLowerCase();
  return n.length > 0 && text.toLowerCase().includes(n);
}

/** Installed has every file on disk; Backlog was never played; On objective
 * is named in the open mission. Battle.net sits out Backlog. */
export function filterTiles(
  steam: LibraryGame[],
  battlenet: BattlenetGame[],
  tab: LibraryTab,
  query: string,
  objective: string,
): LibraryTile[] {
  const q = query.trim().toLowerCase();
  const steamTiles: LibraryTile[] = steam
    .filter((g) => {
      if (tab === "installed") return g.installed;
      if (tab === "backlog") return g.playtimeMin === 0 && g.lastPlayed === 0;
      if (tab === "onObjective") return namesGame(objective, g.name);
      return true;
    })
    .filter((g) => !q || g.name.toLowerCase().includes(q))
    .map((game) => ({ kind: "steam" as const, game }));
  const bnetTiles: LibraryTile[] = battlenet
    .filter((g) => {
      if (tab === "backlog") return false;
      if (tab === "onObjective") return namesGame(objective, g.name);
      return true;
    })
    .filter((g) => !q || g.name.toLowerCase().includes(q))
    .map((game) => ({ kind: "battlenet" as const, game }));
  return [...steamTiles, ...bnetTiles];
}

/** Kept for existing tests: Steam-only filter. */
export function filterGames(games: LibraryGame[], tab: LibraryTab, query: string): LibraryGame[] {
  return filterTiles(games, [], tab === "onObjective" ? "all" : tab, query, "").flatMap((t) =>
    t.kind === "steam" ? [t.game] : [],
  );
}

/** "Never played", "45 min played" or "12.6 h played". */
export function playtimeLabel(minutes: number): string {
  if (minutes <= 0) return "Never played";
  if (minutes < 60) return `${minutes} min played`;
  return `${Math.round(minutes / 6) / 10} h played`;
}

const coverKey = (appId: number, shape: CoverShape) => `${appId}:${shape}`;
const bnetCoverKey = (product: string, shape: CoverShape) => `bnet:${product}:${shape}`;

function initials(name: string): string {
  const words = name.split(/\s+/).filter((w) => /[\p{L}\p{N}]/u.test(w));
  return words
    .slice(0, 2)
    .map((w) => [...w][0] ?? "")
    .join("")
    .toUpperCase();
}

function Art({
  name,
  seed,
  src,
  shape,
}: {
  name: string;
  seed: number;
  src: string | null | undefined;
  shape: CoverShape;
}) {
  if (src) return <img className={`library-art ${shape}`} src={src} alt="" draggable={false} />;
  return (
    <div
      className={`library-art ${shape} placeholder`}
      style={{ "--art-hue": `${(seed * 47) % 360}` } as CSSProperties}
      aria-hidden="true"
    >
      <span>{initials(name)}</span>
    </div>
  );
}

function useNearViewport(
  ref: RefObject<Element | null>,
  onVisible: () => void,
  enabled = true,
) {
  const want = useEffectEvent(onVisible);
  useEffect(() => {
    if (!enabled) return;
    const el = ref.current;
    if (!el || typeof IntersectionObserver === "undefined") {
      want();
      return;
    }
    const seen = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          want();
          seen.disconnect();
        }
      },
      { rootMargin: "400px" },
    );
    seen.observe(el);
    return () => seen.disconnect();
  }, [enabled, ref]);
}

function Tile({
  tile,
  src,
  picked,
  onPick,
  onWant,
}: {
  tile: LibraryTile;
  src: string | null | undefined;
  picked: boolean;
  onPick: () => void;
  onWant: () => void;
}) {
  const ref = useRef<HTMLButtonElement>(null);
  useNearViewport(ref, onWant);
  return (
    <li>
      <button
        ref={ref}
        type="button"
        className="library-tile"
        aria-pressed={picked}
        aria-label={tileName(tile)}
        onClick={onPick}
      >
        <Art name={tileName(tile)} seed={tileSeed(tile)} src={src} shape="tall" />
        <span className="library-name">{tileName(tile)}</span>
      </button>
    </li>
  );
}

function pickOf(t: LibraryTile): LibraryPick {
  return t.kind === "steam"
    ? { kind: "steam", appId: t.game.appId }
    : { kind: "battlenet", product: t.game.product };
}

function samePick(a: LibraryPick | null, b: LibraryPick): boolean {
  if (!a) return false;
  if (a.kind === "steam" && b.kind === "steam") return a.appId === b.appId;
  if (a.kind === "battlenet" && b.kind === "battlenet") return a.product === b.product;
  return false;
}

function companionTarget(tile: LibraryTile): CompanionTarget {
  return tile.kind === "steam"
    ? { kind: "steam", appId: tile.game.appId, lastPlayed: tile.game.lastPlayed }
    : { kind: "battlenet", seed: tile.game.seed };
}

function CreationThumb({
  tile,
  onOpen,
  onRemove,
}: {
  tile: ImagineTile;
  onOpen: () => void;
  onRemove?: () => void;
}) {
  const ref = useRef<HTMLButtonElement>(null);
  const [near, setNear] = useState(false);
  const [src, setSrc] = useState("");
  useNearViewport(ref, () => setNear(true), !tile.video);
  useEffect(() => {
    if (!near || tile.video || typeof imagineThumb !== "function") return;
    let live = true;
    imagineThumb(tile.name).then(
      (url) => {
        if (live) setSrc(url);
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, [near, tile.name, tile.video]);
  const label = tile.title || tile.prompt || "Saved creation";
  return (
    <li className={tile.tall ? "imagine-tile tall" : "imagine-tile"}>
      <button
        ref={ref}
        type="button"
        className="media-item"
        aria-label={`Open ${label}`}
        onClick={onOpen}
      >
        {tile.video ? (
          <span className="imagine-video" aria-hidden="true">
            ▶ Video
          </span>
        ) : src ? (
          <img src={src} alt="" />
        ) : (
          <span className="imagine-video" aria-hidden="true" />
        )}
      </button>
      <div className="imagine-tile-foot">
        <span className="imagine-caption">{label}</span>
        {onRemove && (
          <button
            type="button"
            className="quiet"
            aria-label={`Remove ${label} from Creations`}
            onClick={onRemove}
          >
            Remove
          </button>
        )}
      </div>
    </li>
  );
}

export function friendlyOpenError(name: string, err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err ?? "");
  const detail = raw.replace(/^Error:\s*/i, "").trim();
  return detail ? `Couldn't open ${name}: ${detail}` : `Couldn't open ${name}. Please try again.`;
}

function MediaLightbox({
  name,
  label,
  alt,
  video,
  load,
  onClose,
  onFail,
}: {
  name: string;
  label: string;
  alt?: string | null;
  video: boolean;
  load: () => Promise<string>;
  onClose: () => void;
  onFail: (message: string) => void;
}) {
  const [src, setSrc] = useState("");
  const runLoad = useEffectEvent(load);
  const reportFail = useEffectEvent(onFail);
  useEffect(() => {
    let live = true;
    runLoad().then(
      (url) => {
        if (live) setSrc(url);
      },
      (err) => {
        if (live) reportFail(friendlyOpenError(label, err));
      },
    );
    return () => {
      live = false;
    };
  }, [label]);
  return <Lightbox src={src} name={name} alt={alt} video={video} onClose={onClose} />;
}

function OpenedCreation({
  tile,
  onClose,
  onFail,
}: {
  tile: ImagineTile;
  onClose: () => void;
  onFail: (message: string) => void;
}) {
  const desc = tile.prompt || tile.title;
  return (
    <MediaLightbox
      name={tile.name}
      label={tile.title || tile.prompt || tile.name}
      alt={desc}
      video={tile.video}
      load={() =>
        typeof imagineImage === "function"
          ? imagineImage(tile.name)
          : Promise.reject(new Error("Preview isn't available right now."))
      }
      onClose={onClose}
      onFail={onFail}
    />
  );
}

function ArtifactThumb({
  item,
  onOpen,
}: {
  item: ChatArtifact;
  onOpen: () => void;
}) {
  const ref = useRef<HTMLButtonElement>(null);
  const [near, setNear] = useState(false);
  const [src, setSrc] = useState("");
  useNearViewport(ref, () => setNear(true), item.kind === "image");
  useEffect(() => {
    if (!near || item.kind !== "image" || typeof chatPictureThumb !== "function") return;
    let live = true;
    chatPictureThumb(item.path).then(
      (url) => {
        if (live) setSrc(url);
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, [near, item.kind, item.path]);
  return (
    <button
      ref={ref}
      type="button"
      className="media-item"
      aria-label={`Open ${item.name}`}
      onClick={onOpen}
    >
      {item.kind === "video" ? (
        <span className="imagine-video" aria-hidden="true">
          ▶ Video
        </span>
      ) : item.kind === "image" && src ? (
        <img src={src} alt="" />
      ) : (
        <span className="imagine-video" aria-hidden="true">
          {artifactKindLabel(item.kind)}
        </span>
      )}
    </button>
  );
}

function OpenErrorBanner({
  message,
  onDismiss,
}: {
  message: string | null;
  onDismiss: () => void;
}) {
  if (!message) return null;
  return (
    <div className="library-creations-status">
      <p className="error" role="alert">
        {message}
      </p>
      <button type="button" className="quiet" onClick={onDismiss}>
        Dismiss
      </button>
    </div>
  );
}

function LoadErrorBanner({
  message,
  onRetry,
}: {
  message: string;
  onRetry: () => void;
}) {
  return (
    <div className="library-creations-status">
      <p className="error" role="alert">
        {message}
      </p>
      <button type="button" className="quiet" onClick={onRetry}>
        Try again
      </button>
    </div>
  );
}

function GalleryMore({
  shown,
  total,
  onMore,
}: {
  shown: number;
  total: number;
  onMore: () => void;
}) {
  if (shown >= total) return null;
  return (
    <div className="library-creations-status">
      <button type="button" className="quiet" onClick={onMore}>
        Show more
      </button>
      <span className="card-status">
        Showing {shown} of {total}
      </span>
    </div>
  );
}

function ArtifactsGallery({
  query,
  onOpenChat,
  onOpenPrintLab,
}: {
  query: string;
  onOpenChat?: (id: string) => void;
  onOpenPrintLab?: (path: string) => void;
}) {
  const [items, setItems] = useState<ChatArtifact[] | null>(null);
  const [open, setOpen] = useState<{ item: ChatArtifact; attempt: number } | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [openError, setOpenError] = useState<string | null>(null);
  const [more, setMore] = useState<{ query: string; extra: number }>({ query: "", extra: 0 });
  const [saves, setSaves] = useState<Record<string, "saving" | "saved">>({});
  const [loadTry, setLoadTry] = useState(0);
  const attemptRef = useRef(0);
  const liveRef = useRef(true);

  useEffect(() => {
    liveRef.current = true;
    return () => {
      liveRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (typeof listChatArtifacts !== "function") return;
    let live = true;
    listChatArtifacts().then(
      (list) => {
        if (live) {
          setItems(list);
          setError(null);
        }
      },
      (err) => {
        if (live) setError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }, [loadTry]);

  function retryLoad() {
    setItems(null);
    setError(null);
    setLoadTry((n) => n + 1);
  }

  const visible = filterArtifacts(items ?? [], query);
  const extra = more.query === query ? more.extra : 0;
  const shown = visible.slice(0, GALLERY_PAGE_SIZE + extra);

  function openArtifact(item: ChatArtifact) {
    setOpenError(null);
    attemptRef.current += 1;
    setOpen({ item, attempt: attemptRef.current });
  }

  async function run(step: () => Promise<void>) {
    setNote(null);
    try {
      await step();
    } catch (err) {
      setNote(errorText(err));
    }
  }

  async function copyPath(path: string) {
    setNote((await copyText(path)) ? "Copied." : "Couldn't copy.");
  }

  async function saveToLibrary(item: ChatArtifact) {
    if (item.kind !== "image" && item.kind !== "video") return;
    if (saves[item.id] || typeof saveChatMediaToLibrary !== "function") return;
    setNote(null);
    setSaves((prev) => ({ ...prev, [item.id]: "saving" }));
    try {
      await saveChatMediaToLibrary(item.path, item.name);
      if (!liveRef.current) return;
      setSaves((prev) => ({ ...prev, [item.id]: "saved" }));
    } catch (err) {
      if (!liveRef.current) return;
      setSaves((prev) => {
        const next = { ...prev };
        delete next[item.id];
        return next;
      });
      setNote(errorText(err));
    }
  }

  return (
    <div className="library-creations library-artifacts">
      {error && <LoadErrorBanner message={error} onRetry={retryLoad} />}
      <OpenErrorBanner message={openError} onDismiss={() => setOpenError(null)} />
      {note && (
        <p className="note" role="status">
          {note}
        </p>
      )}
      {items === null && !error && <p className="empty">Loading chat artifacts…</p>}
      {items !== null && items.length === 0 && (
        <p className="empty empty-with-icon">
          <FileStack size={28} strokeWidth={1.8} aria-hidden className="empty-icon" />
          {ARTIFACTS_EMPTY}
        </p>
      )}
      {items !== null && items.length > 0 && visible.length === 0 && (
        <p className="empty">No artifacts match.</p>
      )}
      {shown.length > 0 && (
        <>
          <ul className="imagine-gallery" aria-label="Artifacts">
            {shown.map((item) => (
              <li key={item.id} className="imagine-tile artifact-tile">
                <ArtifactThumb item={item} onOpen={() => openArtifact(item)} />
                <span className="imagine-caption">{item.name}</span>
                <span className="card-status">
                  {artifactKindLabel(item.kind)}
                  {item.chatTitle ? ` · ${item.chatTitle}` : ""}
                </span>
                {item.kind === "model3d" && inShell() && open?.item.id === item.id && (
                  <div className="artifact-model-preview">
                    <ModelArtifactPreview key={open.attempt} path={item.path} />
                    <div className="card-media-actions">
                      <button type="button" className="quiet" onClick={() => void run(() => openChatArtifact(item.path))}>Open original</button>
                      <button type="button" className="quiet" onClick={() => setOpen(null)}>Close preview</button>
                    </div>
                  </div>
                )}
                <div className="card-media-actions">
                  {onOpenChat && (
                    <button type="button" className="quiet" onClick={() => onOpenChat(item.chatId)}>
                      Open chat
                    </button>
                  )}
                  <button type="button" className="quiet" onClick={() => openArtifact(item)}>
                    {item.kind === "model3d" && inShell() ? "Preview 3D model" : "Open"}
                  </button>
                  {item.kind === "model3d" && onOpenPrintLab && (
                    <button type="button" className="quiet" onClick={() => onOpenPrintLab(item.path)}>
                      Open in Print Lab
                    </button>
                  )}
                  {item.kind !== "link" && typeof revealChatArtifact === "function" && (
                    <button
                      type="button"
                      className="quiet"
                      onClick={() => void run(() => revealChatArtifact(item.path))}
                    >
                      Show in folder
                    </button>
                  )}
                  <button type="button" className="quiet" onClick={() => void copyPath(item.path)}>
                    Copy
                  </button>
                  {(item.kind === "image" || item.kind === "video") &&
                    typeof saveChatMediaToLibrary === "function" && (
                      <button
                        type="button"
                        className="quiet"
                        aria-label={
                          saves[item.id] === "saved"
                            ? `Saved ${item.name}`
                            : saves[item.id] === "saving"
                              ? `Saving ${item.name}`
                              : `Save ${item.name} to Library`
                        }
                        disabled={saves[item.id] === "saving" || saves[item.id] === "saved"}
                        onClick={() => void saveToLibrary(item)}
                      >
                        {saves[item.id] === "saved"
                          ? "Saved"
                          : saves[item.id] === "saving"
                            ? "Saving…"
                            : "Save to Library"}
                      </button>
                    )}
                </div>
              </li>
            ))}
          </ul>
          <GalleryMore
            shown={shown.length}
            total={visible.length}
            onMore={() => setMore({ query, extra: extra + GALLERY_PAGE_SIZE })}
          />
        </>
      )}
      {open && (open.item.kind === "image" || open.item.kind === "video") && (
        <MediaLightbox
          key={`${open.item.id}:${open.attempt}`}
          name={open.item.name}
          label={open.item.name}
          alt={open.item.chatTitle ? `${open.item.name} from ${open.item.chatTitle}` : undefined}
          video={open.item.kind === "video"}
          load={() => {
            const loader = open.item.kind === "video" ? chatMedia : chatPicture;
            return typeof loader === "function"
              ? loader(open.item.path)
              : Promise.reject(new Error("Preview isn't available right now."));
          }}
          onClose={() => setOpen(null)}
          onFail={(msg) => {
            setOpen(null);
            setOpenError(msg);
          }}
        />
      )}
      {open && open.item.kind !== "image" && open.item.kind !== "video" && !(open.item.kind === "model3d" && inShell()) && (
        <ArtifactDialog
          name={open.item.name}
          onOpen={() =>
            void run(async () => {
              if (typeof openChatArtifact === "function") await openChatArtifact(open.item.path);
              else if (open.item.kind === "link") {
                const safe = safeExternalUrl(open.item.path);
                if (!safe) throw new Error("Only web links (http or https) can be opened.");
                window.open(safe, "_blank", "noopener,noreferrer");
              }
            })
          }
          onCopy={() => void copyPath(open.item.path)}
          onClose={() => setOpen(null)}
        />
      )}
    </div>
  );
}

function ArtifactDialog({
  name,
  onOpen,
  onCopy,
  onClose,
}: {
  name: string;
  onOpen: () => void;
  onCopy: () => void;
  onClose: () => void;
}) {
  const close = useRef<HTMLButtonElement>(null);
  const box = useRef<HTMLDivElement>(null);
  useModalFocus(box);
  useEffect(() => {
    close.current?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <div ref={box} className="lightbox" role="dialog" aria-modal="true" aria-label="Artifact" onClick={onClose}>
      <div className="lightbox-buttons" onClick={(e) => e.stopPropagation()}>
        <p className="note">{name}</p>
        <button type="button" onClick={onOpen}>
          Open
        </button>
        <button type="button" className="quiet" onClick={onCopy}>
          Copy
        </button>
        <button ref={close} type="button" className="quiet" onClick={onClose}>
          Close
        </button>
      </div>
    </div>
  );
}

function CreationsGallery({ query }: { query: string }) {
  const [tiles, setTiles] = useState<ImagineTile[] | null>(null);
  const [open, setOpen] = useState<{ tile: ImagineTile; attempt: number } | null>(null);
  const [wall, setWall] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [openError, setOpenError] = useState<string | null>(null);
  const [more, setMore] = useState<{ query: string; extra: number }>({ query: "", extra: 0 });
  const [loadTry, setLoadTry] = useState(0);
  const attemptRef = useRef(0);
  const canRemove = inShell() && typeof removeCreation === "function";

  function removeTile(tile: ImagineTile) {
    removeCreation(tile.id).then(
      (page) => setTiles(page?.tiles ?? []),
      (err) =>
        setOpenError(`Couldn't remove ${tile.title || "that creation"}: ${errorText(err)}`),
    );
  }

  function openTile(tile: ImagineTile) {
    setOpenError(null);
    attemptRef.current += 1;
    setOpen({ tile, attempt: attemptRef.current });
  }

  useEffect(() => {
    if (typeof getImagine !== "function") return;
    let live = true;
    getImagine().then(
      (page) => {
        if (live) {
          setTiles(page?.tiles ?? []);
          setError(null);
        }
      },
      (err) => {
        if (live) setError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }, [loadTry]);

  function retryLoad() {
    setTiles(null);
    setError(null);
    setLoadTry((n) => n + 1);
  }

  useEffect(() => {
    if (typeof onWallNews !== "function") return;
    let live = true;
    let unlisten: (() => void) | null = null;
    onWallNews((news) => {
      if (!live) return;
      if (news.state === "painting") {
        setWall(news.title);
        setStatus(paintingLine(news.title));
        setError(null);
      } else if (news.state === "painted") {
        setWall(null);
        setStatus(wallLine(news.title));
        if (typeof getImagine === "function") {
          getImagine().then(
            (page) => {
              if (live) setTiles(page?.tiles ?? []);
            },
            () => {},
          );
        }
      } else if (news.state === "failed") {
        setWall(null);
        setStatus(WALL_RETRY);
        setError(null);
      }
    }).then(
      (stop) => {
        if (live) unlisten = stop;
        else stop();
      },
      () => {},
    );
    return () => {
      live = false;
      unlisten?.();
    };
  }, []);

  const q = query.trim().toLowerCase();
  const visible = (tiles ?? []).filter(
    (t) => !q || t.title.toLowerCase().includes(q) || t.prompt.toLowerCase().includes(q),
  );
  const extra = more.query === query ? more.extra : 0;
  const shown = visible.slice(0, GALLERY_PAGE_SIZE + extra);

  return (
    <div className="library-creations">
      {status && (
        <div className="library-creations-status">
          <p className="note" role="status" aria-busy={wall !== null}>
            {status}
          </p>
          {wall !== null && (
            <button type="button" className="quiet" onClick={() => void imagineCancel()}>
              Stop
            </button>
          )}
        </div>
      )}
      {error && <LoadErrorBanner message={error} onRetry={retryLoad} />}
      <OpenErrorBanner message={openError} onDismiss={() => setOpenError(null)} />
      {tiles === null && !error && <p className="empty">Loading saved creations…</p>}
      {tiles !== null && tiles.length === 0 && (
        <p className="empty empty-with-icon">
          <Images size={28} strokeWidth={1.8} aria-hidden className="empty-icon" />
          {CREATIONS_EMPTY}
        </p>
      )}
      {tiles !== null && tiles.length > 0 && visible.length === 0 && (
        <p className="empty">No creations match.</p>
      )}
      {shown.length > 0 && (
        <>
          <ul className="imagine-gallery" aria-label="Creations">
            {shown.map((item) => (
              <CreationThumb
                key={item.id}
                tile={item}
                onOpen={() => openTile(item)}
                onRemove={canRemove ? () => removeTile(item) : undefined}
              />
            ))}
          </ul>
          <GalleryMore
            shown={shown.length}
            total={visible.length}
            onMore={() => setMore({ query, extra: extra + GALLERY_PAGE_SIZE })}
          />
        </>
      )}
      {open && (
        <OpenedCreation
          key={`${open.tile.id}:${open.attempt}`}
          tile={open.tile}
          onClose={() => setOpen(null)}
          onFail={(msg) => {
            setOpen(null);
            setOpenError(msg);
          }}
        />
      )}
    </div>
  );
}

/** The Library page: Steam and Battle.net covers, with a companion frame. */
export function Library({
  onOpenChat,
  onOpenPrintLab,
  onAsk,
}: {
  onOpenChat?: (id: string) => void;
  onOpenPrintLab?: (path: string) => void;
  onAsk?: (text: string) => void;
} = {}) {
  const [page, setPage] = useState<LibraryPage | null>(null);
  const [bnet, setBnet] = useState<BattlenetGame[]>([]);
  const [mission, setMission] = useState<Mission | null>(null);
  const [tab, setTab] = useState<LibraryTab>("all");
  const [query, setQuery] = useState("");
  const [picked, setPicked] = useState<LibraryPick | null>(null);
  const [covers, setCovers] = useState<Record<string, string | null>>({});
  const [note, setNote] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loadTry, setLoadTry] = useState(0);
  const [busy, setBusy] = useState(false);
  const asked = useRef(new Set<string>());
  const libScroll = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let live = true;
    getLibrary().then(
      (next) => {
        if (!live) return;
        setPage(next);
        setLoadError(null);
      },
      (err) => {
        if (live) setLoadError(errorText(err));
      },
    );
    getBattlenet().then(
      (p) => {
        if (live) setBnet(p.games);
      },
      () => {
        if (live) setBnet([]);
      },
    );
    getMission().then(
      (p) => {
        if (live) setMission(p.mission);
      },
      () => {
        if (live) setMission(null);
      },
    );
    return () => {
      live = false;
    };
  }, [loadTry]);

  function retryLoad() {
    setPage(null);
    setLoadError(null);
    setLoadTry((n) => n + 1);
  }

  function wantSteam(appId: number, shape: CoverShape) {
    const key = coverKey(appId, shape);
    if (asked.current.has(key)) return;
    asked.current.add(key);
    libraryCover(appId, shape).then(
      (src) => setCovers((now) => ({ ...now, [key]: src })),
      () => setCovers((now) => ({ ...now, [key]: null })),
    );
  }

  function wantBnet(product: string, shape: CoverShape) {
    const key = bnetCoverKey(product, shape);
    if (asked.current.has(key)) return;
    asked.current.add(key);
    battlenetCover(product, shape).then(
      (src) => setCovers((now) => ({ ...now, [key]: src })),
      () => setCovers((now) => ({ ...now, [key]: null })),
    );
  }

  const objective = objectiveText(mission);
  const shown =
    page || bnet.length > 0 ? filterTiles(page?.games ?? [], bnet, tab, query, objective) : [];
  const virtualizeLibraryGrid = shouldVirtualize(shown.length);
  const tile = shown.find((t) => samePick(picked, pickOf(t))) ?? shown[0];

  const steamId = tile?.kind === "steam" ? tile.game.appId : undefined;
  const bnetProduct = tile?.kind === "battlenet" ? tile.game.product : undefined;
  const wantWide = useEffectEvent((appId: number) => wantSteam(appId, "wide"));
  const wantBnetWide = useEffectEvent((product: string) => wantBnet(product, "wide"));
  useEffect(() => {
    if (steamId !== undefined) wantWide(steamId);
  }, [steamId]);
  useEffect(() => {
    if (bnetProduct !== undefined) wantBnetWide(bnetProduct);
  }, [bnetProduct]);

  async function playSteam(g: LibraryGame) {
    setBusy(true);
    try {
      setNote(await libraryPlay(g.appId));
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function playBnet(g: BattlenetGame) {
    setBusy(true);
    try {
      setNote(await battlenetPlay(g.product));
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  async function openBnetFolder(g: BattlenetGame) {
    setBusy(true);
    try {
      setNote(await battlenetOpenFolder(g.product));
    } catch (err) {
      setNote(errorText(err));
    } finally {
      setBusy(false);
    }
  }

  const emptyLibrary =
    page !== null && !page.steamFound && bnet.length === 0
      ? NO_STEAM
      : page !== null && page.games.length === 0 && bnet.length === 0
        ? NO_GAMES
        : null;
  const emptyFilter =
    shown.length === 0 && (page !== null || bnet.length > 0)
      ? tab === "onObjective" && !objective.trim()
        ? NO_OBJECTIVE
        : NO_MATCH
      : null;

  return (
    <PageShell className="library" aria-label="Library">
      <div className="library-head">
        <div className="switch" role="group" aria-label="Library view">
          {TABS.map((t) => (
            <button key={t} type="button" aria-pressed={tab === t} onClick={() => setTab(t)}>
              {TAB_LABELS[t]}
            </button>
          ))}
        </div>
        <input
          type="search"
          aria-label={
            tab === "creations"
              ? "Search creations"
              : tab === "artifacts"
                ? "Search artifacts"
                : "Search games"
          }
          placeholder={
            tab === "creations"
              ? "Search creations"
              : tab === "artifacts"
                ? "Search artifacts"
                : "Search games"
          }
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
      </div>
      {tab === "creations" ? (
        <CreationsGallery query={query} />
      ) : tab === "artifacts" ? (
        <ArtifactsGallery query={query} onOpenChat={onOpenChat} onOpenPrintLab={onOpenPrintLab} />
      ) : (
        <>
          {loadError && <LoadErrorBanner message={loadError} onRetry={retryLoad} />}
          {note && (
            <p className="note" role="status">
              {note}
            </p>
          )}
          {page === null && bnet.length === 0 && !note && !loadError && (
            <p className="empty">Loading your games…</p>
          )}
          {emptyLibrary && <p className="empty">{emptyLibrary}</p>}
          {emptyFilter && !emptyLibrary && (
            <div className="empty">
              <p>{emptyFilter}</p>
              {query.trim() !== "" ? (
                <button type="button" className="quiet" onClick={() => setQuery("")}>
                  Clear search
                </button>
              ) : (
                tab !== "all" && (
                  <button type="button" className="quiet" onClick={() => setTab("all")}>
                    Show all games
                  </button>
                )
              )}
            </div>
          )}
          {tile && (
            <SplitPane className="library-body" ratio="minmax(0, 1fr) clamp(300px, 24cqi, 440px)">
              {virtualizeLibraryGrid ? (
                <div ref={libScroll} className="library-grid-scroller">
                  <VirtualGrid
                    items={shown}
                    itemKey={(t) => tileKey(t)}
                    minItemWidthPx={168}
                    gapPx={12}
                    estimateSize={() => 210}
                    getScrollElement={() => libScroll.current}
                    renderItem={(t) => (
                      <Tile
                        tile={t}
                        src={
                          t.kind === "steam"
                            ? covers[coverKey(t.game.appId, "tall")]
                            : covers[bnetCoverKey(t.game.product, "tall")]
                        }
                        picked={samePick(picked ?? pickOf(tile), pickOf(t))}
                        onPick={() => {
                          setNote(null);
                          setPicked(pickOf(t));
                        }}
                        onWant={() => {
                          if (t.kind === "steam") wantSteam(t.game.appId, "tall");
                          else wantBnet(t.game.product, "tall");
                        }}
                      />
                    )}
                    ariaLabel="Games"
                    className="library-grid library-grid--virtual"
                  />
                </div>
              ) : (
                <FluidGrid
                  as="ul"
                  className="library-grid"
                  minItemWidth="clamp(144px, 14cqi, 210px)"
                  aria-label="Games"
                >
                  {shown.map((t) => (
                    <Tile
                      key={tileKey(t)}
                      tile={t}
                      src={
                        t.kind === "steam"
                          ? covers[coverKey(t.game.appId, "tall")]
                          : covers[bnetCoverKey(t.game.product, "tall")]
                      }
                      picked={samePick(picked ?? pickOf(tile), pickOf(t))}
                      onPick={() => {
                        setNote(null);
                        setPicked(pickOf(t));
                      }}
                      onWant={() => {
                        if (t.kind === "steam") wantSteam(t.game.appId, "tall");
                        else wantBnet(t.game.product, "tall");
                      }}
                    />
                  ))}
                </FluidGrid>
              )}
              <aside className="library-detail card" aria-label="Game details">
                <div className="library-detail-hero">
                  <Art
                    name={tileName(tile)}
                    seed={tileSeed(tile)}
                    src={
                      tile.kind === "steam"
                        ? covers[coverKey(tile.game.appId, "wide")]
                        : covers[bnetCoverKey(tile.game.product, "wide")]
                    }
                    shape="wide"
                  />
                </div>
                <div className="library-detail-summary">
                  <h2>{tileName(tile)}</h2>
                  {tile.kind === "steam" && (
                    <>
                      <div className="library-detail-meta">
                        <p className="card-status">{playtimeLabel(tile.game.playtimeMin)}</p>
                        {tile.game.lastPlayed > 0 && (
                          <p className="card-status">
                            Last played {new Date(tile.game.lastPlayed * 1000).toLocaleDateString()}
                          </p>
                        )}
                        {!tile.game.installed && (
                          <p className="card-status">Steam is still downloading or updating it.</p>
                        )}
                      </div>
                      <div className="library-detail-actions">
                        <button type="button" disabled={busy} onClick={() => void playSteam(tile.game)}>
                          Play
                        </button>
                      </div>
                    </>
                  )}
                  {tile.kind === "battlenet" && (
                    <>
                      <div className="library-detail-meta">
                        <p className="card-status">
                          {tile.game.prefix ? "Battle.net in a Wine prefix" : "Battle.net"}
                        </p>
                      </div>
                      <div className="library-detail-actions">
                        <button type="button" disabled={busy} onClick={() => void playBnet(tile.game)}>
                          Play
                        </button>
                        <button
                          type="button"
                          className="quiet"
                          disabled={busy}
                          onClick={() => void openBnetFolder(tile.game)}
                        >
                          Open folder
                        </button>
                      </div>
                    </>
                  )}
                </div>
                <GameCompanion
                  key={tileKey(tile)}
                  target={companionTarget(tile)}
                  gameName={tileName(tile)}
                  onAsk={onAsk}
                >
                  {companionScreen(tile)}
                </GameCompanion>
              </aside>
            </SplitPane>
          )}
        </>
      )}
    </PageShell>
  );
}
