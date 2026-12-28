import { useEffect, useRef, useState } from "react";
import { pulseAct, pulseImage, type PulsePost } from "../../api";
import { errorText } from "../../errorText";
import { externalUrlOk, openExternal } from "../../external";
import { preparePrintLab, type PulsePrint } from "./api";
import "./PulsePrints.css";

const PAGE = 12;

function priceLabel(price: PulsePrint["price"]): string {
  switch (price) {
    case "free":
      return "Free";
    case "paid":
      return "Paid";
    case "unknown":
      return "Price unknown";
    case "local":
      return "Downloaded";
    default: {
      const unreachable: never = price;
      return unreachable;
    }
  }
}

function fitLabel(fit: PulsePrint["printers"][number]["fit"]): string {
  switch (fit) {
    case "fits":
      return "Fits: ";
    case "suggested":
    case "unknown":
    case "too_large":
      return "";
    default: {
      const unreachable: never = fit;
      return unreachable;
    }
  }
}

function Thumbnail({ name, title }: { name?: string; title: string }) {
  const box = useRef<HTMLDivElement>(null);
  const [near, setNear] = useState(() => typeof IntersectionObserver === "undefined");
  const [image, setImage] = useState<{ name: string; src: string } | null>(null);

  useEffect(() => {
    const el = box.current;
    if (near || !el || !name) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          setNear(true);
          observer.disconnect();
        }
      },
      { rootMargin: "600px" },
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, [near, name]);

  useEffect(() => {
    if (!near || !name) return;
    let live = true;
    pulseImage(name).then(
      (src) => {
        if (live && src) setImage({ name, src });
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, [near, name]);

  const src = image && image.name === name ? image.src : "";
  return (
    <div className="pulse-print-thumb" ref={box}>
      {src ? (
        <img src={src} alt={`Preview of ${title}`} decoding="async" onError={() => setImage(null)} />
      ) : (
        <svg viewBox="0 0 48 48" aria-hidden="true" focusable="false">
          <path
            d="M24 6 40 15v18l-16 9-16-9V15l16-9Zm0 18 16-9M24 24 8 15m16 9v18"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinejoin="round"
          />
        </svg>
      )}
    </div>
  );
}

interface CardProps {
  post: PulsePost;
  busy: boolean;
  onLike: () => void;
  onLess: () => void;
  onMute: () => void;
  onOpenPrintLab?: (name: string) => void;
}

function PrintCard({ post, busy, onLike, onLess, onMute, onOpenPrintLab }: CardProps) {
  const info = post.print3d;
  const [opening, setOpening] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [handoffFailed, setHandoffFailed] = useState(false);
  const pending = useRef(false);
  const live = useRef(true);

  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
    };
  }, []);

  if (!info) return null;

  function openLink(url: string) {
    setError(null);
    void openExternal(url).then(
      () => {
        void pulseAct(post.id, "opened").catch(() => {});
      },
      (err) => {
        if (live.current) setError(errorText(err));
      },
    );
  }

  async function handoff(choose: boolean) {
    if (!onOpenPrintLab || pending.current) return;
    pending.current = true;
    setOpening(true);
    setError(null);
    try {
      const name = await preparePrintLab(post.id, choose);
      if (name) {
        void pulseAct(post.id, "opened").catch(() => {});
        if (live.current) {
          setHandoffFailed(false);
          onOpenPrintLab(name);
        }
      }
    } catch (err) {
      if (live.current) {
        setError(errorText(err));
        setHandoffFailed(true);
      }
    } finally {
      pending.current = false;
      if (live.current) setOpening(false);
    }
  }

  const chips = info.searchChips.filter((c) => externalUrlOk(c.url));
  return (
    <li className="card pulse-print-card" aria-label={post.title}>
      <Thumbnail name={post.images[0]} title={post.title} />
      <div className="pulse-print-body">
        <div className="pulse-print-meta">
          <span className={`pulse-print-badge pulse-print-price--${info.price}`}>
            {priceLabel(info.price)}
          </span>
          <span>
            {post.source}
            {info.creator ? ` · ${info.creator}` : ""}
          </span>
        </div>
        <h3>{post.title}</h3>
        <p className="pulse-print-why">{info.explanation}</p>
        {post.summary && <p className="pulse-print-summary">{post.summary}</p>}
        <ul className="pulse-print-list" aria-label="Printer fit">
          {info.printers.map((p) => (
            <li key={p.label} className={`pulse-print-badge pulse-print-fit--${p.fit}`}>
              {fitLabel(p.fit)}
              {p.label}
            </li>
          ))}
        </ul>
        {info.tags.length > 0 && (
          <ul className="pulse-print-list pulse-print-tags" aria-label="Model tags">
            {info.tags.map((t) => (
              <li key={t}>{t}</li>
            ))}
          </ul>
        )}
        {chips.length > 0 && (
          <div className="pulse-print-search" role="group" aria-label="Search for similar models">
            <span>Search</span>
            {chips.map((c) => (
              <button key={c.label} type="button" className="quiet" onClick={() => openLink(c.url)}>
                {c.label}
              </button>
            ))}
          </div>
        )}
        <div className="pulse-print-actions" role="group" aria-label="Taste">
          <button type="button" className="quiet" aria-pressed={post.loved} disabled={busy} onClick={onLike}>
            Like
          </button>
          <button
            type="button"
            className="quiet"
            disabled={busy}
            title={post.topic ? `Show less of ${post.topic}` : undefined}
            onClick={onLess}
          >
            Less
          </button>
          <button
            type="button"
            className="quiet"
            disabled={busy}
            title={post.topic ? `Mute ${post.topic}` : undefined}
            onClick={onMute}
          >
            Mute
          </button>
        </div>
        <div className="pulse-print-footer">
          {info.handoff === "chooseFile" && onOpenPrintLab && (
            <p className="note">
              Download this model from its source, then choose the downloaded file.
            </p>
          )}
          {info.handoff === "unavailable" && onOpenPrintLab && (
            <p className="note">
              The original file is missing or isn't supported. Choose an STL, 3MF, OBJ or GLB file.
            </p>
          )}
          <div className="pulse-print-actions">
            {onOpenPrintLab && (
              <button
                type="button"
                className="wb-primary-btn"
                disabled={opening}
                onClick={() => void handoff(false)}
              >
                {opening ? "Opening…" : "Open in Print Lab"}
              </button>
            )}
            {onOpenPrintLab && handoffFailed && (
              <button
                type="button"
                className="quiet"
                disabled={opening}
                onClick={() => void handoff(true)}
              >
                Choose downloaded file
              </button>
            )}
            {externalUrlOk(post.link) && (
              <button type="button" className="quiet" onClick={() => openLink(post.link)}>
                View source
              </button>
            )}
          </div>
          {error && (
            <p className="status status--error" role="alert">
              {error}
            </p>
          )}
        </div>
      </div>
    </li>
  );
}

type Filter = "all" | "free" | "paid" | "local";

export function PulsePrints({
  posts,
  busy,
  onLike,
  onLess,
  onMute,
  onOpenPrintLab,
}: {
  posts: PulsePost[];
  busy: boolean;
  onLike: (post: PulsePost) => void;
  onLess: (post: PulsePost) => void;
  onMute: (post: PulsePost) => void;
  onOpenPrintLab?: (name: string) => void;
}) {
  const [filter, setFilter] = useState<Filter>("all");
  const [limit, setLimit] = useState(PAGE);
  const prints = posts.filter((p) => p.print3d);
  const filters: { id: Filter; label: string }[] = [
    { id: "all", label: "All" },
    { id: "free", label: "Free" },
    { id: "paid", label: "Paid" },
    { id: "local", label: "Downloaded" },
  ];
  const shown = prints.filter((p) => filter === "all" || p.print3d?.price === filter);

  return (
    <section className="pulse-prints" aria-label="3D Prints">
      <div className="pulse-prints-head">
        <h2>3D Prints</h2>
        {prints.length > 0 && (
          <div className="pulse-print-actions" role="group" aria-label="Filter 3D prints">
            {filters
              .filter((f) => f.id === "all" || f.id === filter || prints.some((p) => p.print3d?.price === f.id))
              .map((f) => (
                <button
                  key={f.id}
                  type="button"
                  className="quiet"
                  aria-pressed={filter === f.id}
                  onClick={() => {
                    setFilter(f.id);
                    setLimit(PAGE);
                  }}
                >
                  {f.label}
                </button>
              ))}
          </div>
        )}
      </div>
      {shown.length === 0 ? (
        <p className="empty">
          {prints.length === 0
            ? "No 3D print ideas yet. Pulse finds models based on the 3D files you download."
            : "No 3D prints match this filter."}
        </p>
      ) : (
        <ul className="pulse-prints-grid">
          {shown.slice(0, limit).map((post) => (
            <PrintCard
              key={post.id}
              post={post}
              busy={busy}
              onLike={() => onLike(post)}
              onLess={() => onLess(post)}
              onMute={() => onMute(post)}
              onOpenPrintLab={onOpenPrintLab}
            />
          ))}
        </ul>
      )}
      {shown.length > limit && (
        <button type="button" className="quiet" onClick={() => setLimit((n) => n + PAGE)}>
          Show more 3D prints
        </button>
      )}
    </section>
  );
}
