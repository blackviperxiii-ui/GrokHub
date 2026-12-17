// The left rail lists pages in collapsible groups, with pins at the top.
// Default shows Core and You; More reveals Work, Make and PC. Settings stays
// at the foot. A page that is not in the visible groups still gets a temporary
// slot while it is open so the rail marks where you are.
import { useEffect, useState, type KeyboardEvent, type MouseEvent } from "react";
import type { Capabilities, Profile } from "./api";
import { Tooltip } from "./features/floating/Tooltip";
import { railSections, railViews, type RailSectionId, type View } from "./features/rail/paletteShell";
import { preloadView, VIEW_LABELS } from "./features/views/viewRegistry";
import { OVERFLOW_RAIL_SECTIONS, PRIMARY_RAIL_SECTIONS } from "./railPrefs";
import { Avatar } from "./Profile";
import { TabIcon } from "./TabIcon";

const STEP: Record<string, 1 | -1> = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 };
const PHONE_RAIL = "(max-width: 600px)";
// Match styles.css: labels in the compact rail are visually hidden.
const COMPACT_RAIL = "(max-width: 980px)";

/** Page buttons on the rail; section headers stay on Tab, not arrows. */
function pageButtons(nav: HTMLElement): HTMLButtonElement[] {
  return [...nav.querySelectorAll<HTMLButtonElement>("button")].filter(
    (b) =>
      getComputedStyle(b).display !== "none" &&
      !b.classList.contains("rail-section-toggle") &&
      !b.classList.contains("rail-more"),
  );
}

/** Arrow keys move between the rail's page buttons, wrapping; Home and End
 * jump to either end. Tab still walks section headers too. */
function onArrows(event: KeyboardEvent<HTMLElement>) {
  const buttons = pageButtons(event.currentTarget);
  const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
  if (at < 0) return;
  let next: number;
  if (event.key in STEP) next = (at + STEP[event.key] + buttons.length) % buttons.length;
  else if (event.key === "Home") next = 0;
  else if (event.key === "End") next = buttons.length - 1;
  else return;
  event.preventDefault();
  buttons[next].focus();
}

export function Rail({
  caps,
  view,
  pinned,
  collapsed,
  onOpen,
  onPin,
  onToggleSection,
  profile = null,
  onProfile,
}: {
  caps: Capabilities;
  view: View;
  pinned: readonly View[];
  collapsed: readonly RailSectionId[];
  onOpen: (view: View) => void;
  onPin: (view: View, pinned: boolean) => void;
  onToggleSection: (id: RailSectionId) => void;
  /** Your name and picture, at the foot; with `onProfile` it opens Settings → Account. */
  profile?: Profile | null;
  onProfile?: () => void;
}) {
  const [moreOpen, setMoreOpen] = useState(false);
  const [phoneRail, setPhoneRail] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia(PHONE_RAIL).matches
      : false,
  );
  useEffect(() => {
    if (typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia(PHONE_RAIL);
    const sync = () => {
      setPhoneRail(mq.matches);
      setMoreOpen(false);
    };
    mq.addEventListener("change", sync);
    return () => mq.removeEventListener("change", sync);
  }, []);
  const [compactRail, setCompactRail] = useState(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia(COMPACT_RAIL).matches
      : false,
  );
  useEffect(() => {
    if (typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia(COMPACT_RAIL);
    const sync = () => setCompactRail(mq.matches);
    mq.addEventListener("change", sync);
    sync();
    return () => mq.removeEventListener("change", sync);
  }, []);
  const opts = { pinned: [...pinned] };
  const rail = railViews(caps, opts);
  const top = rail.filter((name) => name !== "settings");
  const sections = railSections(caps, opts);
  const primary = sections.filter((section) => PRIMARY_RAIL_SECTIONS.includes(section.id));
  const overflow = sections.filter((section) => OVERFLOW_RAIL_SECTIONS.includes(section.id));
  const overflowViews = new Set(overflow.flatMap((section) => section.views));
  const visibleViews = new Set<View>([
    ...pinned.filter((name) => name !== "settings"),
    ...primary.flatMap((section) => section.views),
    ...(moreOpen ? [...overflowViews] : []),
  ]);
  // Open page not in the visible groups (palette jump into overflow while More
  // is shut, or a page outside the catalog) gets a temporary slot.
  const slot = visibleViews.has(view) || view === "settings" ? null : view;
  const pinnedSet = new Set(pinned);
  const folded = new Set(collapsed);

  const topSet = new Set<string>(top);
  const pinnedTop = pinned.filter((name) => topSet.has(name));
  const mobileViews = new Set<View>(["home", "chat", "workboard", caps.pulse ? "pulse" : "automations"]);
  if (view !== "settings") mobileViews.add(view);
  const moreCount = overflow.reduce((n, section) => n + section.views.length, 0);

  function renderSection(section: (typeof sections)[number]) {
    const open = !folded.has(section.id);
    return (
      <div key={section.id} className="rail-section" data-section={section.id}>
        <Tooltip label={section.label} disabled={!compactRail} placement={phoneRail ? "top" : "right"} touchHold={!phoneRail}>
          <button
            type="button"
            className="rail-section-toggle"
            aria-label={section.label}
            aria-expanded={open}
            onClick={() => onToggleSection(section.id)}
          >
            <span aria-hidden="true">{open ? "▾" : "▸"}</span>
            <span className="rail-section-label">{section.label}</span>
          </button>
        </Tooltip>
        {open && section.views.map((name) => renderItem(name))}
      </div>
    );
  }

  function renderItem(name: View) {
    function onContext(event: MouseEvent) {
      if (name === "settings") return;
      event.preventDefault();
      onPin(name, !pinnedSet.has(name));
    }
    const pinHint =
      name === "settings"
        ? undefined
        : pinnedSet.has(name)
          ? "Pinned. Right-click to unpin."
          : "Right-click to pin.";
    const label = VIEW_LABELS[name];
    return (
      <Tooltip key={name} label={label} disabled={!compactRail} placement={phoneRail ? "top" : "right"} touchHold={!phoneRail}>
        <button
          type="button"
          aria-description={pinHint}
          aria-current={view === name ? "page" : undefined}
          data-mobile-nav={name === "settings" || mobileViews.has(name) ? "true" : undefined}
          onPointerEnter={() => preloadView(name)}
          onFocus={() => preloadView(name)}
          onClick={() => {
            if (phoneRail) setMoreOpen(false);
            onOpen(name);
          }}
          onContextMenu={onContext}
        >
          <TabIcon view={name} size={20} />
          <span className="rail-label">{label}</span>
        </button>
      </Tooltip>
    );
  }

  // Phone bottom tabs need Workboard (or Automations) even when More is shut.
  const phoneExtras =
    phoneRail && !moreOpen
      ? [...overflowViews].filter((name) => mobileViews.has(name) && name !== slot)
      : [];

  return (
    <nav className="rail rail-advanced" aria-label="Views" onKeyDown={onArrows}>
      <div className="rail-sections-scroll">
        {pinnedTop.map((name) => renderItem(name))}
        {primary.map(renderSection)}
        {overflow.length > 0 && (
          <Tooltip label="More" disabled={!compactRail} placement={phoneRail ? "top" : "right"} touchHold={!phoneRail}>
            <button
              type="button"
              className="rail-more"
              aria-label="More"
              aria-expanded={moreOpen}
              data-mobile-nav="true"
              onClick={() => setMoreOpen((open) => !open)}
            >
              <TabIcon view="more" size={20} />
              <span className="rail-label">More</span>
              {!moreOpen && moreCount > 0 && (
                <span className="rail-more-count" aria-hidden="true">
                  {moreCount}
                </span>
              )}
            </button>
          </Tooltip>
        )}
        {moreOpen && (
          <div
            className={phoneRail ? "rail-overflow-sheet" : "rail-overflow"}
            role={phoneRail ? "region" : undefined}
            aria-label={phoneRail ? "More views" : undefined}
          >
            {overflow.map(renderSection)}
          </div>
        )}
        {phoneExtras.map((name) => renderItem(name))}
        {slot && renderItem(slot)}
      </div>
      <div className="rail-end">
        {rail.includes("settings") && renderItem("settings")}
        {profile &&
          (onProfile ? (
            <Tooltip label={profile.shownName} placement={phoneRail ? "top" : "right"} touchHold={!phoneRail}>
              <button
                type="button"
                className="rail-avatar"
                aria-label={`${profile.shownName}, Account settings`}
                onPointerEnter={() => preloadView("settings")}
                onFocus={() => preloadView("settings")}
                onClick={onProfile}
              >
                <Avatar profile={profile} className="rail-avatar-face" />
              </button>
            </Tooltip>
          ) : (
            <Tooltip label={profile.shownName} placement={phoneRail ? "top" : "right"} touchHold={!phoneRail}>
              <span className="rail-avatar" role="img" aria-label={profile.shownName}>
                <Avatar profile={profile} className="rail-avatar-face" />
              </span>
            </Tooltip>
          ))}
      </div>
    </nav>
  );
}
