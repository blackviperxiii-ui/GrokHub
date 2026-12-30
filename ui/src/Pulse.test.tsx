import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  SavedFind,
  FeedPrompt,
  FixView,
  LiveView,
  PulseAct,
  PulseIdea,
  PulsePage,
  PulsePost,
  PulseReminded,
  PulseReviewDone,
  PulseSeed,
} from "./api";

const api = vi.hoisted(() => ({
  getPulse: vi.fn<() => Promise<PulsePage>>(),
  pulseAct: vi.fn<(id: string, act: PulseAct) => Promise<PulsePage>>(),
  pulseDiscuss: vi.fn<(id: string) => Promise<PulseSeed>>(),
  pulseOffer: vi.fn<(id: string, index: number) => Promise<PulseSeed>>(),
  pulseLiveOpen: vi.fn<(id: string, index: number) => Promise<LiveView>>(),
  pulseLiveTick: vi.fn<(index: number, done: boolean) => Promise<LiveView>>(),
  pulseLiveAsk: vi.fn<() => Promise<PulseSeed>>(),
  pulseLiveClose: vi.fn<() => Promise<void>>(),
  pulseRemind: vi.fn<(id: string) => Promise<PulseReminded>>(),
  pulseWhy: vi.fn<(id: string) => Promise<string>>(),
  pulseImage: vi.fn<(name: string) => Promise<string>>(),
  pulseFix: vi.fn<(id: string) => Promise<FixView>>(),
  getFeedPrompt: vi.fn<() => Promise<FeedPrompt>>(),
  openUrl: vi.fn<(url: string) => Promise<void>>(),
  saveFeedPrompt: vi.fn<(text: string) => Promise<FeedPrompt>>(),
  pulseSaved: vi.fn<() => Promise<SavedFind[]>>(),
  pulseUnsave: vi.fn<(url: string) => Promise<SavedFind[]>>(),
  pulseRestoreSaved: vi.fn<(url: string) => Promise<SavedFind[]>>(),
  pulseReviewApply: vi.fn<(id: string) => Promise<PulseReviewDone>>(),
  pulseReviewIssue: vi.fn<(id: string) => Promise<{ text: string; copied: string }>>(),
  pulsePauseAutomation: vi.fn<(id: string) => Promise<PulseReviewDone>>(),
  pulseDoneUndo: vi.fn<(id: string) => Promise<PulseReviewDone>>(),
  pulseDoneStop: vi.fn<() => Promise<PulseReviewDone>>(),
}));

vi.mock("./api", () => api);

const ext = vi.hoisted(() => ({ openExternal: vi.fn<(url: string) => Promise<void>>() }));

vi.mock("./external", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./external")>()),
  ...ext,
}));

import { emojiImage, Snippet } from "./FeedCard";
import { ASK_HELP } from "./PulseLive";
import {
  ADD_INTERESTS,
  DAY_END,
  FEED_EMPTY,
  IGNORED_NOTE,
  MORE_LIKE_NOTE,
  MORE_LIKE_POST_NOTE,
  NOT_INTERESTED_NOTE,
  DWELL_MS,
  DWELL_RATIO,
  LOAD_RETRY_MS,
  NO_POSTS_TODAY,
  PAGE_SIZE,
  PULSE_SHORTCUTS,
  Pulse,
  REFRESH_MS,
  SKILL_ADDED,
  SAVED_NOTE,
} from "./Pulse";

/** The frozen clock for these tests. The fixture post is six minutes old, a
 * gap no time zone's midnight falls inside (offsets step by a quarter hour),
 * so it is dated today wherever the tests run. */
const NOW = Date.UTC(2026, 9, 26, 15, 10);
const DAY_MS = 86_400_000;

/** A local wall-clock time as Unix ms, so the day a post falls on is the same in every zone. */
function at(y: number, m: number, d: number, h = 12, min = 0, s = 0, milli = 0): number {
  return new Date(y, m - 1, d, h, min, s, milli).getTime();
}

/** The feed list top to bottom, the way the page reads: cards by title, day rows marked. */
function rows(): string[] {
  const feed = screen.getByRole("list", { name: "Pulse feed" });
  return Array.from(feed.children).map((li) => {
    if (li.matches(".day-end")) return `--- ${li.getAttribute("aria-label")} ---`;
    if (li.matches(".day-head")) return `# ${li.textContent}`;
    if (li.matches(".day-empty")) return `(${li.textContent})`;
    if (li.matches(".skeleton")) return "…";
    return li.getAttribute("aria-label") ?? "?";
  });
}

function post(over: Partial<PulsePost> = {}): PulsePost {
  return {
    id: "post-1",
    source: "Rust Blog",
    title: "Async closures are stable in Rust 1.99",
    summary:
      "Rust 1.99 makes [async closures stable](https://blog.rust-lang.org/1.99.html) and **faster**.",
    because: "",
    icon: "🦀",
    why: "You follow Rust.",
    images: [],
    createdAt: Date.UTC(2026, 9, 26, 15, 4),
    ago: "2h ago",
    link: "https://blog.rust-lang.org/1.99.html",
    model: "",
    loved: false,
    verdict: null,
    more: "",
    items: [],
    chips: [],
    snooze: false,
    delete: false,
    save: false,
    saved: false,
    ...over,
  };
}

const TITLE = "Async closures are stable in Rust 1.99";

const IDEA: PulseIdea = {
  id: "idea-1",
  title: "I can tidy the workboard",
  icon: "",
  summary: "Close the done cards",
  kind: "Do",
  action: "close every done card on the workboard",
  verdict: null,
  fix: "",
  more: "",
  chips: [],
  loved: false,
  skill: false,
};

const PAGE: PulsePage = {
  feed: [post()],
  today: 1,
  ideas: [{ label: "Productivity", ideas: [IDEA] }],
  note: "",
};


type IoEntry = { target: Element; isIntersecting: boolean; intersectionRatio: number };

class MockIO {
  cb: (entries: IoEntry[]) => void;
  els = new Set<Element>();
  constructor(cb: (entries: IoEntry[]) => void, _opts?: IntersectionObserverInit) {
    this.cb = cb;
    observers.push(this);
  }
  observe(el: Element) {
    this.els.add(el);
  }
  unobserve(el: Element) {
    this.els.delete(el);
  }
  disconnect() {
    this.els.clear();
  }
  trigger(el: Element, ratio: number) {
    this.cb([{ target: el, isIntersecting: ratio > 0, intersectionRatio: ratio }]);
  }
}

let observers: MockIO[] = [];

function installMockIO() {
  observers = [];
  vi.stubGlobal("IntersectionObserver", MockIO);
}

function trigger(el: Element, ratio: number) {
  for (const o of observers) {
    if (o.els.has(el)) o.trigger(el, ratio);
  }
}

/** The feed card, once the dwell watcher observes it. The row is on the page
 * a moment before the effect that watches it runs, and a `trigger` in that gap
 * reaches no observer. */
async function watchedCard(): Promise<HTMLElement> {
  const card = await screen.findByRole("listitem", { name: TITLE });
  await vi.waitFor(() => expect(observers.some((o) => o.els.has(card))).toBe(true));
  return card;
}

function setHidden(hidden: boolean) {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => (hidden ? "hidden" : "visible"),
  });
  Object.defineProperty(document, "hidden", {
    configurable: true,
    get: () => hidden,
  });
  document.dispatchEvent(new Event("visibilitychange"));
}


/** A browser drops focus from an element that is moved in the DOM (the move
 * is a remove and an insert). jsdom keeps it, so tests of a reorder do what
 * the browser does; React then hands focus back at the end of its commit. */
function blurOnMove() {
  for (const method of ["insertBefore", "appendChild"] as const) {
    const real = Node.prototype[method] as (this: Node, ...args: Node[]) => Node;
    vi.spyOn(Node.prototype, method).mockImplementation(function (this: Node, ...args: Node[]) {
      const active = document.activeElement as HTMLElement | null;
      if (active && active !== document.body && args[0].isConnected && args[0].contains(active)) {
        active.blur();
      }
      return real.apply(this, args);
    } as never);
  }
}

function resetMocks() {
  for (const fn of Object.values(api)) fn.mockReset();
  api.pulseImage.mockImplementation((name) => Promise.resolve(`data:image/jpeg;base64,${name}`));
  ext.openExternal.mockReset();
  ext.openExternal.mockResolvedValue();
}

describe("Pulse", () => {
  beforeEach(() => {
    resetMocks();
    // Only the date is frozen: timers stay real unless a test fakes them too.
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(NOW);
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("opens on Feed and switches to Ideas under their headers", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    expect(card).toHaveTextContent("2h ago");
    expect(screen.queryByText("I can tidy the workboard")).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "For You" }));
    expect(screen.getByRole("heading", { name: "Productivity" })).toBeInTheDocument();
    const idea = screen.getByRole("listitem", { name: "I can tidy the workboard" });
    expect(idea).toHaveTextContent("Close the done cards");
    expect(screen.queryByRole("listitem", { name: TITLE })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Edit feed instructions" })).not.toBeInTheDocument();
  });

  it("focuses the requested card beyond the first page and switches to a requested idea", async () => {
    installMockIO();
    const feed = Array.from({ length: PAGE_SIZE + 3 }, (_, i) =>
      post({ id: `post-${i}`, title: `Post number ${i}` }),
    );
    api.getPulse.mockResolvedValue({ ...PAGE, feed });
    const first = { id: `post-${PAGE_SIZE + 2}`, n: 1 };
    const { rerender } = render(<Pulse onRun={() => {}} focus={first} />);

    const card = await screen.findByRole("listitem", { name: `Post number ${PAGE_SIZE + 2}` });
    await vi.waitFor(() => expect(card).toHaveFocus());
    expect(screen.getByRole("listitem", { name: "Post number 0" })).not.toHaveFocus();

    rerender(<Pulse onRun={() => {}} focus={{ id: "idea-1", n: 2 }} />);
    const idea = await screen.findByRole("listitem", { name: "I can tidy the workboard" });
    await vi.waitFor(() => expect(idea).toHaveFocus());
    expect(screen.getByRole("button", { name: "For You" })).toHaveAttribute("aria-pressed", "true");

    rerender(<Pulse onRun={() => {}} focus={{ id: "post-1", n: 3 }} />);
    const again = await screen.findByRole("listitem", { name: "Post number 1" });
    await vi.waitFor(() => expect(again).toHaveFocus());
  });

  it("reloads Pulse to focus a card that arrived after the page loaded", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    const { rerender } = render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: TITLE });

    api.getPulse.mockResolvedValue({
      ...PAGE,
      feed: [post({ id: "new-post", title: "Just arrived" }), post()],
    });
    rerender(<Pulse onRun={() => {}} focus={{ id: "new-post", n: 1 }} />);
    const card = await screen.findByRole("listitem", { name: "Just arrived" });
    await vi.waitFor(() => expect(card).toHaveFocus());
  });

  it("keeps the user's focus when more feed posts load after opening a linked post", async () => {
    installMockIO();
    const feed = Array.from({ length: 12 }, (_, i) =>
      post({ id: `post-${i + 1}`, title: `Post number ${i + 1}` }),
    );
    api.getPulse.mockResolvedValue({ ...PAGE, feed });
    const { container, rerender } = render(<Pulse onRun={() => {}} focus={{ id: "post-2", n: 1 }} />);
    const linked = await screen.findByRole("listitem", { name: "Post number 2" });
    await vi.waitFor(() => expect(document.activeElement).toBe(linked));

    const other = screen.getByRole("listitem", { name: "Post number 4" });
    act(() => other.focus());
    expect(document.activeElement).toBe(other);
    const end = container.querySelector("li.feed-card.skeleton")!;
    await vi.waitFor(() => expect(observers.some((o) => o.els.has(end))).toBe(true));
    act(() => trigger(end, 1));
    await screen.findByRole("listitem", { name: "Post number 11" });
    expect(document.activeElement).toBe(other);

    rerender(<Pulse onRun={() => {}} focus={{ id: "post-2", n: 2 }} />);
    await vi.waitFor(() => expect(document.activeElement).toBe(linked));
  });

  it("a card shows its 3D icon, title and cited snippet, and no old buttons", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    const { container } = render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    expect(container.querySelector(".topic-icon")).toHaveAttribute("src", "/emoji3d/1f980.png");
    expect(within(card).getByText(TITLE)).toHaveClass("feed-title");
    const cite = within(card).getByRole("link", { name: "async closures stable" });
    expect(cite).toHaveAttribute("href", "https://blog.rust-lang.org/1.99.html");
    expect(cite).toHaveAttribute("target", "_blank");
    expect(cite).toHaveAttribute("rel", "noopener noreferrer");
    expect(within(card).getByText("faster").tagName).toBe("STRONG");
    for (const gone of ["Snooze", "Delete", "Not this"]) {
      expect(within(card).queryByRole("button", { name: gone })).not.toBeInTheDocument();
    }
    // The raw link line is gone; the cite is the link.
    expect(card).not.toHaveTextContent("https://blog.rust-lang.org/1.99.html");
  });

  it("the lead image loads near the screen, and Show more opens the rest in a gallery and a lightbox", async () => {
    installMockIO();
    api.pulseImage.mockImplementation((name) =>
      Promise.resolve(
        name.endsWith(".img") ? `data:image/png;base64,${name}` : `data:image/jpeg;base64,${name}`,
      ),
    );
    api.getPulse.mockResolvedValue({
      ...PAGE,
      feed: [
        post({ images: ["aaaaaaaaaaaaaaaa.jpg"] }),
        post({
          id: "post-2",
          title: "Tauri 2.5 ships",
          images: ["bbbbbbbbbbbbbbbb.jpg", "cccccccccccccccc.img", "dddddddddddddddd.webp"],
        }),
      ],
    });
    const { container } = render(<Pulse onRun={() => {}} />);

    const hero = await screen.findByRole("listitem", { name: TITLE });
    const gallery = screen.getByRole("listitem", { name: "Tauri 2.5 ships" });
    const heroLead = hero.querySelector(".feed-lead")!;
    const galleryLead = gallery.querySelector(".feed-lead")!;
    await vi.waitFor(() => {
      expect(observers.some((o) => o.els.has(heroLead))).toBe(true);
      expect(observers.some((o) => o.els.has(galleryLead))).toBe(true);
    });
    // Off screen: nothing is read yet, and the lead box holds its place empty.
    expect(api.pulseImage).not.toHaveBeenCalled();
    expect(heroLead.querySelector("img")).toBeNull();

    trigger(heroLead, 0.1);
    await within(hero).findByRole("button", { name: "Open image 1" });
    expect(api.pulseImage.mock.calls).toEqual([["aaaaaaaaaaaaaaaa.jpg"]]);
    expect(hero.querySelector(".feed-lead .media-item img")).toHaveAttribute(
      "src",
      "data:image/jpeg;base64,aaaaaaaaaaaaaaaa.jpg",
    );

    trigger(galleryLead, 0.1);
    await within(gallery).findByRole("button", { name: "Open image 1" });
    // Only the lead until the card is opened.
    expect(api.pulseImage.mock.calls).toEqual([["aaaaaaaaaaaaaaaa.jpg"], ["bbbbbbbbbbbbbbbb.jpg"]]);
    expect(gallery.querySelector(".media.gallery")).toBeNull();

    await userEvent.click(within(gallery).getByRole("button", { name: "Show more" }));
    await within(gallery).findByRole("button", { name: "Open image 3" });
    expect(gallery.querySelectorAll(".media.gallery img")).toHaveLength(2);
    expect(api.pulseImage.mock.calls).toEqual([
      ["aaaaaaaaaaaaaaaa.jpg"],
      ["bbbbbbbbbbbbbbbb.jpg"],
      ["cccccccccccccccc.img"],
      ["dddddddddddddddd.webp"],
    ]);

    await userEvent.click(within(gallery).getByRole("button", { name: "Open image 2" }));
    const box = screen.getByRole("dialog", { name: "Image" });
    expect(box.querySelector("img")).toHaveAttribute("src", "data:image/png;base64,cccccccccccccccc.img");
    // A .img file saves under the type its bytes are.
    expect(within(box).getByRole("link", { name: "Download" })).toHaveAttribute(
      "download",
      "cccccccccccccccc.png",
    );
    await userEvent.click(within(box).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog", { name: "Image" })).not.toBeInTheDocument();
    expect(container.querySelector(".lightbox")).toBeNull();
    // Closing the lightbox leaves the card open.
    expect(within(gallery).getByRole("button", { name: "Show less" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
  });

  it("the menu holds Why I created this and Not interested", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseWhy.mockResolvedValue("You follow Rust.");
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    const items = within(card).getAllByRole("menuitem").map((b) => b.textContent);
    expect(items).toEqual([
      "More like this",
      "Why I created this",
      "Not interested",
      "Less of this",
      "Mute this",
    ]);
    await userEvent.click(within(card).getByRole("menuitem", { name: "Why I created this" }));
    expect(api.pulseWhy).toHaveBeenCalledWith("post-1");
    expect(await within(card).findByRole("note")).toHaveTextContent("You follow Rust.");
    expect(within(card).queryByRole("menu")).not.toBeInTheDocument();
  });

  it("Snooze sits in the corner menu; Delete is gone and Dismiss removes with zero negative status", async () => {
    const both = { ...PAGE, feed: [post({ snooze: true, delete: true, images: ["a111111111111111.jpg"] })] };
    api.getPulse.mockResolvedValue(both);
    api.pulseAct.mockResolvedValue(both);
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    expect(card).toHaveClass("has-media");
    const row = within(card).getByRole("group", { name: "Card actions" });
    const labels = within(row)
      .getAllByRole("button")
      .map((b) => b.getAttribute("aria-label") ?? b.textContent);
    expect(labels).toEqual(["Like", "Discuss", "Read it"]);
    expect(labels).not.toContain("Delete");
    expect(within(card).queryByRole("group", { name: "Dismiss this post?" })).not.toBeInTheDocument();

    const dismiss = within(card).getByRole("button", { name: "Dismiss" });
    expect(dismiss).toHaveTextContent("×");
    await userEvent.click(dismiss);
    expect(api.pulseAct).toHaveBeenLastCalledWith("post-1", "dismiss");
    expect(screen.queryByRole("status")).not.toBeInTheDocument();

    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("menuitem", { name: "Snooze" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("post-1", "snooze");
  });

  it("every card has a compact primary row (Like first), visible Dismiss ×, and Not interested in ⋯", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseAct.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    expect(within(card).queryByRole("menu")).not.toBeInTheDocument();
    const row = within(card).getByRole("group", { name: "Card actions" });
    const labels = within(row)
      .getAllByRole("button")
      .map((b) => b.getAttribute("aria-label") ?? b.textContent);
    expect(labels).toEqual(["Like", "Discuss", "Read it"]);
    expect(within(card).getByRole("button", { name: "Dismiss" })).toBeInTheDocument();

    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    const notInterested = within(card).getByRole("menuitem", { name: "Not interested" });
    await userEvent.click(notInterested);
    expect(api.pulseAct).toHaveBeenLastCalledWith("post-1", "dislike");
    expect(within(card).queryByRole("group", { name: "Dismiss this post?" })).not.toBeInTheDocument();
    expect(await screen.findByRole("status")).toHaveTextContent("Got it. A few less like that.");
  });

  it("Less and Mute name the card topic, hide the card, and Undo restores it", async () => {
    const rust = post({ topic: "Rust" });
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [rust] });
    api.pulseAct.mockImplementation(async (_id, act) => {
      if (act === "less" || act === "mute") return { ...PAGE, feed: [] };
      return { ...PAGE, feed: [rust] };
    });
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    expect(within(card).getByRole("menuitem", { name: "Less of Rust" })).toBeInTheDocument();
    expect(within(card).getByRole("menuitem", { name: "Mute Rust" })).toBeInTheDocument();
    await userEvent.click(within(card).getByRole("menuitem", { name: "Less of Rust" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("post-1", "less");
    expect(await screen.findByRole("status")).toHaveTextContent("Got it. Less of that topic.");
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("post-1", "undoLess");
    expect(await screen.findByRole("listitem", { name: TITLE })).toBeInTheDocument();

    const restored = await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(within(restored).getByRole("button", { name: "More" }));
    await userEvent.click(within(restored).getByRole("menuitem", { name: "Mute Rust" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("post-1", "mute");
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Muted. Pulse will stop following that area.",
    );
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("post-1", "undoMute");
    expect(await screen.findByRole("listitem", { name: TITLE })).toBeInTheDocument();
  });

  it("a plain digest card keeps minimal actions (Like only in the row)", async () => {
    const digest = post({
      id: "digest-1",
      source: "Morning digest",
      title: "Morning digest",
      link: "",
      summary: "",
      items: [{ cardId: "c1", found: "Rust 1.99", summary: "Async closures shipped." }],
    });
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [digest] });
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: "Morning digest" });
    expect(card).not.toHaveClass("has-media");
    const row = within(card).getByRole("group", { name: "Card actions" });
    expect(
      within(row)
        .getAllByRole("button")
        .map((b) => b.getAttribute("aria-label") ?? b.textContent),
    ).toEqual(["Like"]);
    expect(within(card).getByRole("button", { name: "Dismiss" })).toBeInTheDocument();
  });

  it("an error reads as an error, not as a result", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseAct.mockRejectedValue("That card is gone.");
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("menuitem", { name: "Not interested" }));
    expect(within(card).queryByRole("group", { name: "Dismiss this post?" })).not.toBeInTheDocument();
    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("That card is gone.");
    expect(status).toHaveClass("status--error");
  });

  it("the time carries the full date", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: TITLE });
    expect(within(card).getByText("2h ago")).toHaveAttribute("title", expect.stringContaining("2026"));
  });

  it("Love toggles on and off and Discuss hands the post to chat", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseAct.mockResolvedValue({ ...PAGE, feed: [post({ loved: true })] });
    api.pulseDiscuss.mockResolvedValue({
      conversationId: "pulse-post-1",
      text: "Let's talk about this post from my Pulse feed.",
    });
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    const love = within(card).getByRole("button", { name: "Like" });
    expect(love).toHaveAttribute("aria-pressed", "false");
    // Every button in the row looks the same.
    expect(within(card).getByRole("button", { name: "Discuss" })).toHaveClass("quiet");
    expect(love).toHaveClass("quiet");
    await userEvent.click(love);
    expect(api.pulseAct).toHaveBeenCalledWith("post-1", "love");
    await vi.waitFor(() =>
      expect(within(card).getByRole("button", { name: "Like" })).toHaveAttribute(
        "aria-pressed",
        "true",
      ),
    );
    api.pulseAct.mockResolvedValue(PAGE);
    await userEvent.click(within(card).getByRole("button", { name: "Like" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("post-1", "unlove");
    await vi.waitFor(() =>
      expect(within(card).getByRole("button", { name: "Like" })).toHaveAttribute(
        "aria-pressed",
        "false",
      ),
    );

    await userEvent.click(within(card).getByRole("button", { name: "Discuss" }));
    expect(api.pulseDiscuss).toHaveBeenCalledWith("post-1");
    expect(onRun).toHaveBeenCalledWith(
      "Let's talk about this post from my Pulse feed.",
      "pulse-post-1",
    );
  });

  it("a reported card opens its full report and its chips act on the card", async () => {
    const crash = post({
      id: "crash-1",
      title: "bluetoothd crashed 4 times today",
      summary: "Your Bluetooth service keeps restarting.",
      link: "",
      more: "It stopped with a segfault each time.\n\n**What was checked**\n- 4 crash reports since 9 AM",
      chips: [
        { label: "Restart bluetooth", act: "offer", index: 1 },
        { label: "Discuss", act: "discuss", index: 0 },
        { label: "Ignore for now", act: "ignore", index: 0 },
        { label: "Remind me later", act: "remind", index: 0 },
      ],
    });
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [crash] });
    api.pulseOffer.mockResolvedValue({
      conversationId: "pulse-crash-1",
      text: "Restart the bluetooth service.",
    });
    api.pulseRemind.mockResolvedValue({
      page: { ...PAGE, feed: [] },
      note: "Back tonight, 9:30 PM before you wind down.",
    });
    api.pulseAct.mockResolvedValue({ ...PAGE, feed: [crash] });
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);

    const card = await screen.findByRole("listitem", { name: "bluetoothd crashed 4 times today" });
    // The report waits behind Show more.
    expect(card).toHaveTextContent("Your Bluetooth service keeps restarting.");
    expect(card).not.toHaveTextContent("It stopped with a segfault each time.");
    await userEvent.click(within(card).getByRole("button", { name: "Show more" }));
    const report = within(card).getByRole("region", {
      name: "More about bluetoothd crashed 4 times today",
    });
    expect(report).toHaveTextContent("It stopped with a segfault each time.");
    expect(report).toHaveTextContent("4 crash reports since 9 AM");
    // Primary actions stay in the row; Ignore/Remind move into ⋯.
    const fix = within(card).getByRole("button", { name: "Restart bluetooth" });
    expect(fix).toHaveClass("quiet");
    expect(within(card).queryByRole("button", { name: "Ignore for now" })).not.toBeInTheDocument();
    expect(within(card).queryByRole("button", { name: "Remind me later" })).not.toBeInTheDocument();

    await userEvent.click(fix);
    expect(api.pulseOffer).toHaveBeenCalledWith("crash-1", 1);
    expect(onRun).toHaveBeenCalledWith("Restart the bluetooth service.", "pulse-crash-1");

    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("menuitem", { name: "Ignore for now" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("crash-1", "ignore");
    expect(await screen.findByRole("status")).toHaveTextContent(IGNORED_NOTE);

    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("menuitem", { name: "Remind me later" }));
    expect(api.pulseRemind).toHaveBeenCalledWith("crash-1");
    await vi.waitFor(() =>
      expect(screen.getByRole("status")).toHaveTextContent(
        "Back tonight, 9:30 PM before you wind down.",
      ),
    );
    expect(
      screen.queryByRole("listitem", { name: "bluetoothd crashed 4 times today" }),
    ).not.toBeInTheDocument();
  });

  it("a card says where it is from and why, and Read it opens the source", async () => {
    api.getPulse.mockResolvedValue({
      ...PAGE,
      feed: [post({ source: "Helldivers 2 on Steam", because: "You play Helldivers 2" })],
    });
    api.pulseAct.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    expect(card.querySelector(".feed-source")).toHaveTextContent(
      "Helldivers 2 on Steam · You play Helldivers 2",
    );
    await userEvent.click(within(card).getByRole("button", { name: "Read it" }));
    // openExternal, not openUrl: a paired browser opens the page in its own tab.
    expect(ext.openExternal.mock.calls).toEqual([["https://blog.rust-lang.org/1.99.html"]]);
    expect(api.openUrl).not.toHaveBeenCalled();
    // Reading counts toward card taste, quietly.
    expect(api.pulseAct.mock.calls).toEqual([["post-1", "opened"]]);
    expect(ext.openExternal.mock.invocationCallOrder[0]).toBeLessThan(
      api.pulseAct.mock.invocationCallOrder[0],
    );
  });

  it("a post with no source page has no Read it", async () => {
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [post({ link: "" })] });
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: TITLE });
    expect(card.querySelector(".feed-source")).toHaveTextContent("Rust Blog");
    expect(within(card).queryByRole("button", { name: "Read it" })).not.toBeInTheDocument();
  });

  it("a model card's Open in Settings opens the model library on it, and nothing downloads", async () => {
    const model = post({
      source: "Local models",
      title: "Gemma 4 26B-A4B fits this PC",
      link: "",
      model: "gemma-4-26b-a4b-it-abliterated-q4_k",
    });
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [model] });
    api.pulseAct.mockResolvedValue(PAGE);
    const onOpenModel = vi.fn();
    const { unmount } = render(<Pulse onRun={() => {}} onOpenModel={onOpenModel} />);
    const card = await screen.findByRole("listitem", { name: "Gemma 4 26B-A4B fits this PC" });
    expect(within(card).queryByRole("button", { name: "Read it" })).not.toBeInTheDocument();
    await userEvent.click(within(card).getByRole("button", { name: "Open in Settings" }));
    expect(onOpenModel).toHaveBeenCalledWith("gemma-4-26b-a4b-it-abliterated-q4_k");
    expect(api.pulseAct).toHaveBeenCalledWith("post-1", "opened");
    unmount();

    // Where local models don't run, the card has no Open in Settings.
    render(<Pulse onRun={() => {}} />);
    const bare = await screen.findByRole("listitem", { name: "Gemma 4 26B-A4B fits this PC" });
    expect(within(bare).queryByRole("button", { name: "Open in Settings" })).not.toBeInTheDocument();
  });

  it("a link post shows Read it and no Open in Settings", async () => {
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [post()] });
    render(<Pulse onRun={() => {}} onOpenModel={vi.fn()} />);
    const card = await screen.findByRole("listitem", { name: TITLE });
    expect(within(card).getByRole("button", { name: "Read it" })).toBeInTheDocument();
    expect(within(card).queryByRole("button", { name: "Open in Settings" })).not.toBeInTheDocument();
  });

  it("today's posts end with That's all for today, then yesterday's under its heading", async () => {
    api.getPulse.mockResolvedValue({
      ...PAGE,
      feed: [post(), post({ id: "old", title: "Older post", createdAt: NOW - DAY_MS })],
      today: 1,
    });
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Older post" });
    expect(rows()).toEqual([TITLE, `--- ${DAY_END} ---`, "# Yesterday", "Older post"]);
    const end = screen.getByRole("separator", { name: DAY_END });
    expect(end).toHaveTextContent(DAY_END);
    expect(end).not.toHaveAttribute("tabindex");
    expect(end.previousElementSibling).toHaveAttribute("aria-label", TITLE);
    const heading = screen.getByRole("heading", { level: 3, name: "Yesterday" });
    expect(heading.parentElement).toBe(end.nextElementSibling);
    expect(heading.parentElement).not.toHaveAttribute("tabindex");
  });

  it("the fixture post is dated today, so a plain page has no day rows", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: TITLE });
    expect(rows()).toEqual([TITLE]);
  });

  it("the weather note opens Personal locations", async () => {
    api.getPulse.mockResolvedValue({
      ...PAGE,
      weatherNote: "Add a location in Personal → Locations to get the daily forecast.",
    });
    const onOpenPersonal = vi.fn();
    render(<Pulse onRun={() => {}} onOpenPersonal={onOpenPersonal} />);
    await userEvent.click(
      await screen.findByRole("button", {
        name: "Add a location in Personal → Locations to get the daily forecast.",
      }),
    );
    expect(onOpenPersonal).toHaveBeenCalled();
  });

  it("an empty feed says what the writer found and offers interests", async () => {
    api.getPulse.mockResolvedValue({
      ...PAGE,
      feed: [],
      today: 0,
      note: "Nothing to look into yet. Add an interest in Settings → Pulse → Interests.",
    });
    const onOpenInterests = vi.fn();
    render(<Pulse onRun={() => {}} onOpenInterests={onOpenInterests} />);
    expect(
      await screen.findByText(
        "Nothing to look into yet. Add an interest in Settings → Pulse → Interests.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(FEED_EMPTY)).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: ADD_INTERESTS }));
    expect(onOpenInterests).toHaveBeenCalled();
  });

  it("looks for new posts once a minute while open", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getPulse
        .mockResolvedValueOnce(PAGE)
        .mockResolvedValue({ ...PAGE, feed: [post({ id: "new", title: "Fresh post" }), post()] });
      render(<Pulse onRun={() => {}} />);
      await screen.findByRole("listitem", { name: TITLE });
      expect(screen.queryByRole("listitem", { name: "Fresh post" })).not.toBeInTheDocument();
      await vi.advanceTimersByTimeAsync(REFRESH_MS);
      expect(await screen.findByRole("listitem", { name: "Fresh post" })).toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("drops a stale background poll that resolves after a newer pulseAct", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      let finishPoll!: (p: PulsePage) => void;
      api.getPulse
        .mockResolvedValueOnce(PAGE)
        .mockImplementationOnce(() => new Promise((r) => (finishPoll = r)));
      api.pulseAct.mockResolvedValueOnce({ ...PAGE, feed: [post({ loved: true })] });
      render(<Pulse onRun={() => {}} />);
      const card = await screen.findByRole("listitem", { name: TITLE });
      await vi.advanceTimersByTimeAsync(REFRESH_MS);

      await userEvent.click(within(card).getByRole("button", { name: "Like" }));
      await vi.waitFor(() =>
        expect(within(card).getByRole("button", { name: "Like" })).toHaveAttribute("aria-pressed", "true"),
      );
      await act(async () => finishPoll({ ...PAGE, feed: [post({ loved: false })] }));
      expect(within(card).getByRole("button", { name: "Like" })).toHaveAttribute("aria-pressed", "true");
    } finally {
      vi.useRealTimers();
    }
  });

  it("feed instructions open from the sliders, save, and look for the new post", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getPulse
        .mockResolvedValueOnce(PAGE)
        .mockResolvedValue({ ...PAGE, feed: [post({ id: "new", title: "Fresh post" }), post()] });
      api.getFeedPrompt.mockResolvedValue({ text: "Default text", isDefault: true, note: "" });
      api.saveFeedPrompt.mockResolvedValue({ text: "Only Rust news.", isDefault: false, note: "" });
      render(<Pulse onRun={() => {}} />);

      await screen.findByRole("listitem", { name: TITLE });
      await userEvent.click(screen.getByRole("button", { name: "Edit feed instructions" }));
      const box = await screen.findByLabelText("What should your feed cover?");
      await vi.waitFor(() => expect(box).toHaveValue("Default text"));
      await userEvent.clear(box);
      await userEvent.type(box, "Only Rust news.");
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(api.saveFeedPrompt).toHaveBeenCalledWith("Only Rust news.");
      expect(await screen.findByRole("status")).toHaveTextContent(SAVED_NOTE);
      expect(screen.queryByLabelText("What should your feed cover?")).not.toBeInTheDocument();

      await vi.advanceTimersByTimeAsync(4000);
      expect(await screen.findByRole("listitem", { name: "Fresh post" })).toBeInTheDocument();
      expect(screen.queryByRole("status")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each(["Escape", "Cancel", "toolbar"] as const)(
    "keeps an unsaved feed instructions draft when closed via %s, and clears it after saving",
    async (close) => {
      api.getPulse.mockResolvedValue(PAGE);
      const original = { text: "Default text", isDefault: true, note: "" };
      const saved = { text: "Rust draft", isDefault: false, note: "" };
      api.getFeedPrompt.mockResolvedValue(original);
      api.saveFeedPrompt.mockImplementation(async () => {
        api.getFeedPrompt.mockResolvedValue(saved);
        return saved;
      });
      render(<Pulse onRun={() => {}} />);

      const toolbar = await screen.findByRole("button", { name: "Edit feed instructions" });
      await userEvent.click(toolbar);
      const box = screen.getByRole("textbox", { name: "What should your feed cover?" });
      await vi.waitFor(() => expect(box).toHaveValue(original.text));
      await userEvent.clear(box);
      await userEvent.type(box, saved.text);

      if (close === "Escape") await userEvent.keyboard("{Escape}");
      else if (close === "Cancel") await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
      else await userEvent.click(toolbar);
      expect(screen.queryByRole("dialog", { name: "Edit feed instructions" })).not.toBeInTheDocument();
      expect(api.saveFeedPrompt).not.toHaveBeenCalled();

      await userEvent.click(toolbar);
      expect(screen.getByRole("textbox", { name: "What should your feed cover?" })).toHaveValue(saved.text);
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(api.saveFeedPrompt).toHaveBeenCalledWith(saved.text);
      expect(screen.queryByRole("dialog", { name: "Edit feed instructions" })).not.toBeInTheDocument();

      const refreshed = { ...saved, text: "New saved value" };
      api.getFeedPrompt.mockResolvedValue(refreshed);
      await userEvent.click(toolbar);
      await vi.waitFor(() =>
        expect(screen.getByRole("textbox", { name: "What should your feed cover?" })).toHaveValue(refreshed.text),
      );
    },
  );

  it("opens the feed instructions when the saved prompt comes back empty", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.getFeedPrompt.mockResolvedValue(null as unknown as FeedPrompt);
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(screen.getByRole("button", { name: "Edit feed instructions" }));
    expect(await screen.findByLabelText("What should your feed cover?")).toHaveValue("");
  });

  it("stops looking for the new post when Pulse closes", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getPulse.mockResolvedValue(PAGE);
      api.getFeedPrompt.mockResolvedValue({ text: "Default text", isDefault: true, note: "" });
      api.saveFeedPrompt.mockResolvedValue({ text: "Default text x", isDefault: false, note: "" });
      const view = render(<Pulse onRun={() => {}} />);

      await screen.findByRole("listitem", { name: TITLE });
      await userEvent.click(screen.getByRole("button", { name: "Edit feed instructions" }));
      const box = await screen.findByLabelText("What should your feed cover?");
      await vi.waitFor(() => expect(box).toHaveValue("Default text"));
      await userEvent.type(box, " x");
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(await screen.findByRole("status")).toHaveTextContent(SAVED_NOTE);
      expect(api.getPulse).toHaveBeenCalledTimes(1);

      view.unmount();
      await vi.advanceTimersByTimeAsync(60_000);
      expect(api.getPulse).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("a look still out when Pulse closes does not start another", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getPulse.mockResolvedValue(PAGE);
      api.getFeedPrompt.mockResolvedValue({ text: "Default text", isDefault: true, note: "" });
      api.saveFeedPrompt.mockResolvedValue({ text: "Default text x", isDefault: false, note: "" });
      const view = render(<Pulse onRun={() => {}} />);

      await screen.findByRole("listitem", { name: TITLE });
      await userEvent.click(screen.getByRole("button", { name: "Edit feed instructions" }));
      const box = await screen.findByLabelText("What should your feed cover?");
      await vi.waitFor(() => expect(box).toHaveValue("Default text"));
      await userEvent.type(box, " x");
      await userEvent.click(screen.getByRole("button", { name: "Save" }));
      expect(await screen.findByRole("status")).toHaveTextContent(SAVED_NOTE);
      expect(api.getPulse).toHaveBeenCalledTimes(1);

      let answer: (page: PulsePage) => void = () => {};
      api.getPulse.mockImplementationOnce(() => new Promise<PulsePage>((done) => (answer = done)));
      await vi.advanceTimersByTimeAsync(4000);
      expect(api.getPulse).toHaveBeenCalledTimes(2);

      view.unmount();
      answer(PAGE);
      await vi.advanceTimersByTimeAsync(60_000);
      expect(api.getPulse).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("Cancel closes the instructions without saving", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.getFeedPrompt.mockResolvedValue({ text: "Default text", isDefault: true, note: "" });
    render(<Pulse onRun={() => {}} />);

    await userEvent.click(await screen.findByRole("button", { name: "Edit feed instructions" }));
    await userEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(api.saveFeedPrompt).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog", { name: "Edit feed instructions" })).not.toBeInTheDocument();
  });

  it("shows skeleton rows while loading and the first page of posts", async () => {
    let land: (page: PulsePage) => void = () => {};
    api.getPulse.mockReturnValue(new Promise<PulsePage>((resolve) => (land = resolve)));
    const { container } = render(<Pulse onRun={() => {}} />);
    expect(container.querySelectorAll(".skeleton")).toHaveLength(3);

    const many = Array.from({ length: PAGE_SIZE + 5 }, (_, i) =>
      post({ id: `p${i}`, title: `Post ${i}` }),
    );
    // No IntersectionObserver in this test DOM: every post shows.
    land({ ...PAGE, feed: many });
    expect(await screen.findByRole("listitem", { name: "Post 14" })).toBeInTheDocument();
    expect(container.querySelectorAll(".skeleton")).toHaveLength(0);
  });

  it("a click on the idea row is Let's do it: noted, then its action goes to chat", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseAct.mockResolvedValue(PAGE);
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);

    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    const idea = screen.getByRole("listitem", { name: "I can tidy the workboard" });
    expect(idea).toHaveTextContent("Close the done cards");
    // An idea with no emoji of its own gets the bulb.
    expect(idea.querySelector("img.idea-icon")).toHaveAttribute("src", "/emoji3d/1f4a1.png");
    await userEvent.click(within(idea).getByRole("button", { name: /I can tidy the workboard/ }));
    expect(api.pulseAct).toHaveBeenCalledWith("idea-1", "accept");
    expect(onRun).toHaveBeenCalledWith("close every done card on the workboard");
  });

  it("a skill idea's Add skill saves the skill and sends nothing to chat", async () => {
    const skill: PulseIdea = {
      ...IDEA,
      id: "idea-skill",
      title: "Tidy the board",
      kind: "Learn",
      summary: "Sort open cards",
      action: "sort cards by due date",
      skill: true,
    };
    const page: PulsePage = { ...PAGE, ideas: [{ label: "", ideas: [skill] }] };
    const after: PulsePage = { ...PAGE, ideas: [] };
    api.getPulse.mockResolvedValue(page);
    api.pulseAct.mockResolvedValue(after);
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);

    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    const row = screen.getByRole("listitem", { name: "Tidy the board" });
    expect(within(row).queryByRole("button", { name: "Let's do it" })).not.toBeInTheDocument();
    await userEvent.click(within(row).getByRole("button", { name: "Add skill" }));
    expect(api.pulseAct).toHaveBeenCalledTimes(1);
    expect(api.pulseAct).toHaveBeenCalledWith("idea-skill", "addSkill");
    expect(await screen.findByRole("status")).toHaveTextContent(SKILL_ADDED);
    expect(onRun).not.toHaveBeenCalled();
    expect(screen.queryByRole("listitem", { name: "Tidy the board" })).not.toBeInTheDocument();
  });

  it("a paired browser shows no Add skill: the skill is added on the computer", async () => {
    const skill: PulseIdea = { ...IDEA, id: "idea-skill", title: "Tidy the board", skill: true };
    api.getPulse.mockResolvedValue({ ...PAGE, ideas: [{ label: "", ideas: [skill] }] });
    api.pulseAct.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} remote />);
    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    const row = screen.getByRole("listitem", { name: "Tidy the board" });
    expect(within(row).queryByRole("button", { name: "Add skill" })).not.toBeInTheDocument();
    expect(within(row).getByRole("button", { name: "Let's do it" })).toBeInTheDocument();
  });

  it("an idea keeps Like and Let's do it in the row, Dismiss × visible, and Not interested in ⋯", async () => {
    const written = { ...IDEA, id: "idea-2", title: "Rust 1.99 upgrade plan", icon: "🦀" };
    const page: PulsePage = {
      ...PAGE,
      feed: [],
      ideas: [
        { label: "", ideas: [written] },
        { label: "Productivity", ideas: [IDEA] },
      ],
    };
    const likedPage: PulsePage = {
      ...page,
      ideas: [
        { label: "", ideas: [{ ...written, loved: true }] },
        { label: "Productivity", ideas: [IDEA] },
      ],
    };
    api.getPulse.mockResolvedValue(page);
    api.pulseAct.mockImplementation(async (_id, act) => (act === "moreLike" ? likedPage : page));
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);

    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    expect(screen.getAllByRole("heading").map((h) => h.textContent)).toEqual(["Productivity"]);
    const row = screen.getByRole("listitem", { name: "Rust 1.99 upgrade plan" });
    expect(row.querySelector("img.idea-icon")).toHaveAttribute("src", "/emoji3d/1f980.png");
    const buttons = within(within(row).getByRole("group", { name: "Card actions" }))
      .getAllByRole("button")
      .map((b) => b.getAttribute("aria-label") ?? b.textContent);
    expect(buttons).toEqual(["Like", "Let's do it"]);
    expect(within(row).getByRole("button", { name: "Dismiss" })).toHaveTextContent("×");
    expect(within(row).getByRole("button", { name: "More" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Snooze" })).toBeNull();
    const main = within(row).getByRole("button", { name: "Let's do it" });

    const like = within(row).getByRole("button", { name: "Like" });
    expect(like).toHaveAttribute("aria-pressed", "false");
    await userEvent.click(like);
    expect(api.pulseAct).toHaveBeenCalledTimes(1);
    expect(api.pulseAct).toHaveBeenLastCalledWith("idea-2", "moreLike");
    expect(await screen.findByRole("status")).toHaveTextContent(MORE_LIKE_NOTE);
    const heart = within(row).getByRole("button", { name: "Like" });
    expect(heart).toHaveAttribute("aria-pressed", "true");
    expect(heart).toHaveTextContent("♥");

    api.pulseAct.mockImplementation(async (_id, act) => (act === "unlove" ? page : likedPage));
    await userEvent.click(heart);
    expect(api.pulseAct).toHaveBeenLastCalledWith("idea-2", "unlove");
    const likeAgain = within(row).getByRole("button", { name: "Like" });
    expect(likeAgain).toHaveAttribute("aria-pressed", "false");
    expect(likeAgain).toHaveTextContent("♡ Like");

    api.pulseAct.mockImplementation(async (_id, act) => (act === "moreLike" ? likedPage : page));
    await userEvent.click(likeAgain);
    expect(api.pulseAct.mock.calls.filter((c) => c[1] === "moreLike")).toHaveLength(2);
    expect(api.pulseAct).toHaveBeenLastCalledWith("idea-2", "moreLike");
    expect(within(row).getByRole("button", { name: "Like" })).toHaveAttribute("aria-pressed", "true");

    await userEvent.click(within(row).getByRole("button", { name: "Dismiss" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("idea-2", "dismiss");

    await userEvent.click(within(row).getByRole("button", { name: "More" }));
    await userEvent.click(within(row).getByRole("menuitem", { name: "Not interested" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("idea-2", "notInterested");
    expect(within(row).queryByRole("group", { name: "Dismiss this post?" })).not.toBeInTheDocument();
    expect(await screen.findByRole("status")).toHaveTextContent(NOT_INTERESTED_NOTE);

    await userEvent.click(main);
    expect(api.pulseAct).toHaveBeenLastCalledWith("idea-2", "accept");
    expect(onRun).toHaveBeenCalledWith("close every done card on the workboard");
  });

  it("a liked idea keeps its heart when Pulse is read again", async () => {
    const liked = { ...IDEA, id: "idea-2", title: "Rust 1.99 upgrade plan", loved: true };
    api.getPulse.mockResolvedValue({
      ...PAGE,
      feed: [],
      ideas: [{ label: "", ideas: [liked] }],
    });
    render(<Pulse onRun={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    const like = within(screen.getByRole("listitem", { name: "Rust 1.99 upgrade plan" })).getByRole(
      "button",
      { name: "Like" },
    );
    expect(like).toHaveAttribute("aria-pressed", "true");
    expect(like).toHaveTextContent("♥");
    expect(api.pulseAct).not.toHaveBeenCalled();
  });

  it("reduced motion skips the pop when an idea Like turns into a heart", async () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn(() => ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} })),
    );
    const written = { ...IDEA, id: "idea-2", title: "Rust 1.99 upgrade plan" };
    const page: PulsePage = { ...PAGE, feed: [], ideas: [{ label: "", ideas: [written] }] };
    const likedPage: PulsePage = {
      ...page,
      ideas: [{ label: "", ideas: [{ ...written, loved: true }] }],
    };
    api.getPulse.mockResolvedValue(page);
    api.pulseAct.mockResolvedValue(likedPage);
    render(<Pulse onRun={() => {}} />);
    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    const like = within(screen.getByRole("listitem", { name: "Rust 1.99 upgrade plan" })).getByRole(
      "button",
      { name: "Like" },
    );
    await userEvent.click(like);
    const heart = within(screen.getByRole("listitem", { name: "Rust 1.99 upgrade plan" })).getByRole(
      "button",
      { name: "Like" },
    );
    expect(heart).toHaveAttribute("aria-pressed", "true");
    expect(heart).toHaveTextContent("♥");
    expect(heart).not.toHaveClass("card-like-pop");
  });

  it("a crash idea shows its report and chips, and Discuss opens its own chat", async () => {
    const crash: PulseIdea = {
      ...IDEA,
      id: "crash-1",
      title: "bluetoothd crashed 4 times today",
      summary: "Your Bluetooth service keeps restarting.",
      more: "It stopped with a segfault each time.",
      chips: [
        { label: "Find out why", act: "offer", index: 0 },
        { label: "Discuss", act: "discuss", index: 0 },
        { label: "Ignore for now", act: "ignore", index: 0 },
        { label: "Remind me later", act: "remind", index: 0 },
      ],
    };
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [], ideas: [{ label: "", ideas: [crash] }] });
    api.pulseDiscuss.mockResolvedValue({ conversationId: "pulse-crash-1", text: "Tell me more about this." });
    api.pulseOffer.mockResolvedValue({ conversationId: "pulse-crash-1", text: "Read bluetoothd's crash history." });
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);
    await userEvent.click(await screen.findByRole("button", { name: "For You" }));

    const row = screen.getByRole("listitem", { name: "bluetoothd crashed 4 times today" });
    expect(within(row).queryByRole("button", { name: "Let's do it" })).not.toBeInTheDocument();
    // Not interested lives inside the ⋯ menu rather than inline in the action row.
    await userEvent.click(within(row).getByRole("button", { name: "More" }));
    expect(within(row).getAllByRole("menuitem", { name: "Not interested" })).toHaveLength(1);
    expect(within(row).getByRole("menuitem", { name: "Ignore for now" })).toBeInTheDocument();
    expect(within(row).getByRole("menuitem", { name: "Remind me later" })).toBeInTheDocument();
    expect(row).toHaveTextContent("It stopped with a segfault each time.");

    await userEvent.click(within(row).getByRole("button", { name: "Discuss" }));
    expect(onRun).toHaveBeenLastCalledWith("Tell me more about this.", "pulse-crash-1");
    await userEvent.click(within(row).getByRole("button", { name: "Find out why" }));
    expect(api.pulseOffer).toHaveBeenCalledWith("crash-1", 0);
    expect(onRun).toHaveBeenLastCalledWith("Read bluetoothd's crash history.", "pulse-crash-1");
  });

  it("a Live offer chip opens the checklist dialog, and Ask hands it to the card's chat", async () => {
    const liveCard = post({
      id: "fans-1",
      title: "GPU hit 87°C in the last session",
      summary: "The fans can run full speed for a bit.",
      link: "",
      chips: [
        { label: "Run the fans at full speed", act: "offer", index: 0, mode: "live" },
        { label: "Discuss", act: "discuss", index: 0 },
      ],
    });
    const liveView: LiveView = {
      cardId: "fans-1",
      label: "Run the fans at full speed",
      title: "GPU hit 87°C in the last session",
      summary: "Save each fan, set full speed, then check.",
      steps: [
        { plain: "Save each fan's setting.", mark: "pending" },
        { plain: "Set every fan to full speed.", mark: "pending" },
      ],
      phase: "ready",
      result: null,
    };
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [liveCard] });
    api.pulseLiveOpen.mockResolvedValue(liveView);
    api.pulseLiveClose.mockResolvedValue();
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);
    const card = await screen.findByRole("listitem", { name: "GPU hit 87°C in the last session" });
    await userEvent.click(within(card).getByRole("button", { name: "Run the fans at full speed" }));
    expect(api.pulseLiveOpen).toHaveBeenCalledWith("fans-1", 0);
    expect(api.pulseOffer).not.toHaveBeenCalled();
    expect(onRun).not.toHaveBeenCalled();
    expect(await screen.findByRole("dialog", { name: "Run the fans at full speed" })).toBeVisible();
    expect(screen.getByRole("checkbox", { name: "Save each fan's setting." })).not.toBeChecked();
    expect(screen.queryByRole("button", { name: "Start fix" })).toBeNull();

    // Ask Nyx Agent to help puts the fix in the card's chat, unsent.
    api.pulseLiveAsk.mockResolvedValue({ conversationId: "pulse-fans-1", text: "Save each fan, set full speed, then check." });
    await userEvent.click(screen.getByRole("button", { name: ASK_HELP }));
    expect(onRun).toHaveBeenCalledWith("Save each fan, set full speed, then check.", "pulse-fans-1");
    await vi.waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Run the fans at full speed" })).toBeNull(),
    );
  });

  it("Pause it on a failing automation's card pauses it here and never opens a chat", async () => {
    const failing: PulseIdea = {
      ...IDEA,
      id: "auto-card",
      title: '"Sync notes" failed 6 times in a row',
      chips: [
        { label: "Find out why", act: "offer", index: 0 },
        { label: "Pause it", act: "pause", index: 0 },
        { label: "Discuss", act: "discuss", index: 0 },
      ],
    };
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [], ideas: [{ label: "", ideas: [failing] }] });
    api.pulsePauseAutomation.mockResolvedValue({
      line: 'Paused "Sync notes". Undo is in Settings > Behavior.',
      page: { ...PAGE, feed: [], ideas: [] },
    });
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);
    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    const row = screen.getByRole("listitem", { name: '"Sync notes" failed 6 times in a row' });
    await userEvent.click(within(row).getByRole("button", { name: "Pause it" }));
    expect(api.pulsePauseAutomation).toHaveBeenCalledWith("auto-card");
    expect(api.pulseOffer).not.toHaveBeenCalled();
    expect(onRun).not.toHaveBeenCalled();
    expect(
      await screen.findByText('Paused "Sync notes". Undo is in Settings > Behavior.'),
    ).toBeInTheDocument();
  });

  it("a Done for you card's Undo needs a pointer click and a confirm, and Stop turns it off", async () => {
    const done = post({
      id: "dfy-1",
      title: 'Paused "Sync notes": it failed 6 times in a row',
      summary: "Last error: disk full. Undo turns it back on.",
      link: "",
      done: { answered: false },
    });
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [done] });
    api.pulseDoneUndo.mockResolvedValue({
      line: 'Undid GrokHub\'s change to the automation auto-sync.',
      page: { ...PAGE, feed: [{ ...done, done: { answered: true } }] },
    });
    api.pulseDoneStop.mockResolvedValue({
      line: "Turned off. GrokHub won't pause automations on its own.",
      page: { ...PAGE, feed: [done] },
    });
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: done.title });
    const undo = within(card).getByRole("button", { name: "Undo" });
    // Enter on the focused button does nothing.
    undo.focus();
    await userEvent.keyboard("{Enter}");
    expect(within(card).queryByRole("group", { name: "Turn it back on?" })).toBeNull();
    await userEvent.click(undo);
    const ask = within(card).getByRole("group", { name: "Turn it back on?" });
    expect(api.pulseDoneUndo).not.toHaveBeenCalled();
    await userEvent.click(within(ask).getByRole("button", { name: "Undo" }));
    expect(api.pulseDoneUndo).toHaveBeenCalledWith("dfy-1");
    expect(
      await screen.findByText("Undid GrokHub's change to the automation auto-sync."),
    ).toBeInTheDocument();
    // Answered: the buttons go away.
    const after = screen.getByRole("listitem", { name: done.title });
    expect(within(after).queryByRole("button", { name: "Undo" })).toBeNull();
    expect(within(after).queryByRole("button", { name: "Stop doing this" })).toBeNull();
  });

  it("Stop doing this on a Done for you card turns the switch off", async () => {
    const done = post({
      id: "dfy-2",
      title: 'Paused "Mail digest": it failed 5 times in a row',
      link: "",
      done: { answered: false },
    });
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [done, post()] });
    api.pulseDoneStop.mockResolvedValue({
      line: "Turned off. GrokHub won't pause automations on its own.",
      page: { ...PAGE, feed: [done] },
    });
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: done.title });
    // An ordinary post has neither button.
    const plain = screen.getByRole("listitem", { name: TITLE });
    expect(within(plain).queryByRole("button", { name: "Undo" })).toBeNull();
    expect(within(plain).queryByRole("button", { name: "Stop doing this" })).toBeNull();
    await userEvent.click(within(card).getByRole("button", { name: "Stop doing this" }));
    expect(api.pulseDoneStop).toHaveBeenCalledTimes(1);
    expect(api.pulseDoneUndo).not.toHaveBeenCalled();
    expect(
      await screen.findByText("Turned off. GrokHub won't pause automations on its own."),
    ).toBeInTheDocument();
  });

  it("a PC health card reads its verdict and Fix it opens its options, which only advise", async () => {
    const health: PulseIdea = {
      ...IDEA,
      id: "pc-1",
      title: "PC health after Hades",
      summary: "Max GPU 88°C.",
      action: "I just finished a gaming session (Hades).",
      verdict: { tone: "watch", line: "Warmer than usual: GPU peaked at 88°C." },
      fix: "Fix it",
    };
    const page: PulsePage = { ...PAGE, feed: [], ideas: [{ label: "", ideas: [health] }] };
    api.getPulse.mockResolvedValue(page);
    api.pulseAct.mockResolvedValue(page);
    api.pulseFix.mockResolvedValue({
      title: "PC health after Hades",
      verdict: health.verdict,
      options: [
        { kind: "compare", title: "Compare with your last sessions", why: "See this run next to your recent ones.", steps: [] },
        {
          kind: "fpsCap",
          title: "Cap the frame rate in Hades",
          why: "Frames past your refresh rate are heat you never see.",
          steps: ["Set a frame limit at your monitor's refresh rate."],
        },
        { kind: "ask", title: "Ask Nyx Agent about it", why: "Open a chat with this session's numbers.", steps: [] },
      ],
      compare: [
        { session: "This one", time: "40 min", gpuPeak: "88°C", cpuPeak: "70°C", gpuBusy: "90%" },
        { session: "Hades", time: "35 min", gpuPeak: "78°C", cpuPeak: "68°C", gpuBusy: "85%" },
      ],
    });
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);

    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    const row = screen.getByRole("listitem", { name: "PC health after Hades" });
    expect(row).toHaveTextContent("Warmer than usual: GPU peaked at 88°C.");
    expect(within(row).queryByRole("button", { name: "Let's do it" })).toBeNull();
    await userEvent.click(within(row).getByRole("button", { name: "Fix it" }));
    expect(api.pulseFix).toHaveBeenCalledWith("pc-1");
    expect(api.pulseAct).not.toHaveBeenCalled();

    const sheet = await screen.findByRole("dialog", { name: "Fix it" });
    expect(sheet).toHaveTextContent("never changes fans, clocks or drivers");
    const fps = await within(sheet).findByRole("listitem", { name: "Cap the frame rate in Hades" });
    await userEvent.click(within(fps).getByRole("button", { name: "Show steps" }));
    expect(fps).toHaveTextContent("Set a frame limit at your monitor's refresh rate.");
    const compare = within(sheet).getByRole("listitem", { name: "Compare with your last sessions" });
    await userEvent.click(within(compare).getByRole("button", { name: "Compare" }));
    expect(within(compare).getAllByRole("row")).toHaveLength(3);

    await userEvent.click(within(sheet).getByRole("button", { name: "Ask" }));
    expect(screen.queryByRole("dialog", { name: "Fix it" })).toBeNull();
    expect(api.pulseAct).toHaveBeenLastCalledWith("pc-1", "accept");
    await vi.waitFor(() => expect(onRun).toHaveBeenCalledWith("I just finished a gaming session (Hades)."));
  });

  it("a failed act says why, reloads, and does not run", async () => {
    api.getPulse
      .mockResolvedValueOnce(PAGE)
      .mockResolvedValueOnce(PAGE)
      .mockResolvedValueOnce({ ...PAGE, feed: [], ideas: [] });
    api.pulseAct.mockRejectedValue("That card is gone. The page now shows what is left.");
    const onRun = vi.fn();
    render(<Pulse onRun={onRun} />);

    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    await userEvent.click(screen.getByRole("button", { name: /I can tidy the workboard/ }));
    expect(await screen.findByRole("status")).toHaveTextContent("That card is gone.");
    expect(onRun).not.toHaveBeenCalled();
    expect(
      await screen.findByText("Nothing for you yet. I'll add one when I spot something worth doing."),
    ).toBeInTheDocument();
  });

  it("keeps the buttons off until the reload after a failed act lands", async () => {
    let land: (page: PulsePage) => void = () => {};
    api.getPulse
      .mockResolvedValueOnce(PAGE)
      .mockResolvedValueOnce(PAGE)
      .mockReturnValueOnce(new Promise<PulsePage>((resolve) => (land = resolve)));
    api.pulseAct.mockRejectedValue("The Pulse ledger is too large to add to. Nothing was changed.");
    render(<Pulse onRun={vi.fn()} />);

    await userEvent.click(await screen.findByRole("button", { name: "For You" }));
    await userEvent.click(screen.getByRole("button", { name: /I can tidy the workboard/ }));
    expect(await screen.findByRole("status")).toHaveTextContent("The Pulse ledger is too large");
    expect(screen.getByRole("button", { name: /I can tidy the workboard/ })).toBeDisabled();
    land(PAGE);
    await vi.waitFor(() =>
      expect(screen.getByRole("button", { name: /I can tidy the workboard/ })).toBeEnabled(),
    );
  });

  it("maps emoji to the bundled 3D set and renders only links and bold", () => {
    expect(emojiImage("🦀")).toBe("/emoji3d/1f980.png");
    expect(emojiImage("⚙️")).toBe("/emoji3d/2699.png");
    expect(emojiImage("🦄")).toBeNull();
    render(<Snippet text={"<b>raw</b> [bad](javascript:alert(1)) and [ok](https://a.example/x)"} />);
    expect(screen.getByText(/<b>raw<\/b>/)).toBeInTheDocument();
    expect(screen.getAllByRole("link")).toHaveLength(1);
    expect(screen.getByRole("link", { name: "ok" })).toHaveAttribute("href", "https://a.example/x");
  });
  it("Save puts a source post on the Saved page with Discuss and removal", async () => {
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [post({ save: true })] });
    api.pulseAct.mockResolvedValue({ ...PAGE, feed: [post({ save: true, saved: true, loved: true })] });
    const find: SavedFind = {
      title: TITLE,
      url: "https://blog.rust-lang.org/1.99.html",
      sourceName: "Rust Blog",
      summary: "Async closures are stable.",
      because: "You follow Rust",
      savedMs: Date.UTC(2026, 9, 26, 16, 0),
    };
    api.pulseSaved.mockResolvedValue([find]);
    api.pulseUnsave.mockResolvedValue([]);
    api.pulseRestoreSaved.mockResolvedValue([find]);
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    const row = within(card).getByRole("group", { name: "Card actions" });
    const rowNames = within(row)
      .getAllByRole("button")
      .map((b) => b.getAttribute("aria-label") ?? b.textContent);
    expect(rowNames).toEqual(["Like", "Discuss", "Read it"]);
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("menuitem", { name: "Save" }));
    expect(api.pulseAct).toHaveBeenCalledWith("post-1", "save");
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    expect(await within(card).findByRole("menuitem", { name: "Saved" })).toBeDisabled();

    await userEvent.click(screen.getByRole("button", { name: "Saved", pressed: false }));
    const saved = await screen.findByRole("listitem", { name: TITLE });
    expect(saved).toHaveTextContent("Async closures are stable.");
    expect(saved).toHaveTextContent("Rust Blog · You follow Rust");
    expect(within(saved).getByRole("group", { name: "Card actions" })).toHaveTextContent("Discuss");
    expect(within(saved).getAllByRole("button").map((b) => b.textContent)).toEqual(["⋯", "Discuss"]);
    await userEvent.click(within(saved).getByRole("button", { name: "More" }));
    const items = within(saved).getAllByRole("menuitem");
    expect(items.map((i) => i.textContent)).toEqual(["Remove from saved"]);
    await userEvent.click(items[0]);
    expect(api.pulseUnsave).toHaveBeenCalledWith("https://blog.rust-lang.org/1.99.html");
    expect(await screen.findByText(/Nothing saved yet/)).toBeInTheDocument();
    expect(screen.getByText(/Removed from saved/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(api.pulseRestoreSaved).toHaveBeenCalledWith(find.url);
    const restored = await screen.findByRole("listitem", { name: TITLE });
    expect(restored).toHaveTextContent(find.summary);
    expect(within(restored).getByRole("link", { name: TITLE })).toHaveAttribute("href", find.url);
    expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
  });

  it("Saved Discuss uses the saved snapshot even when the feed is gone and shows its age", async () => {
    const clock = vi.spyOn(Date, "now").mockReturnValue(Date.UTC(2026, 9, 29, 16, 0));
    try {
      api.getPulse.mockResolvedValue({ ...PAGE, feed: [], today: 0 });
      const find: SavedFind = {
        title: "Saved independent find", url: "https://example.com/saved",
        sourceName: "Example", summary: "The original summary", because: null,
        savedMs: Date.UTC(2026, 9, 26, 16, 0),
      };
      api.pulseSaved.mockResolvedValue([find]);
      const onRun = vi.fn();
      render(<Pulse onRun={onRun} />);
      await userEvent.click(screen.getByRole("button", { name: "Saved", pressed: false }));
      const card = await screen.findByRole("listitem", { name: find.title });
      expect(within(card).getByText("Saved 3 days ago")).toBeVisible();
      expect(within(card).getByText("Saved 3 days ago")).toHaveAttribute("title", expect.stringContaining("2026"));
      await userEvent.click(within(card).getByRole("button", { name: "Discuss" }));
      expect(onRun).toHaveBeenCalledExactlyOnceWith(
        "Let's talk about this saved Pulse find.\n\n**Saved independent find**\n\nThe original summary\n\nSource: https://example.com/saved",
      );
      expect(api.pulseDiscuss).not.toHaveBeenCalled();
      expect(api.pulseUnsave).not.toHaveBeenCalled();
    } finally {
      clock.mockRestore();
    }
  });

  it("Saved removal offers Undo only briefly, including on the empty page", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    const find: SavedFind = {
      title: "Saved find", url: "https://example.com/saved", sourceName: "Example",
      summary: "Summary", because: null, savedMs: 100,
    };
    api.pulseSaved.mockResolvedValue([find]);
    api.pulseUnsave.mockResolvedValue([]);
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(screen.getByRole("button", { name: "Saved", pressed: false }));
    await userEvent.click(within(await screen.findByRole("listitem", { name: find.title })).getByRole("button", { name: "More" }));
    vi.useFakeTimers();
    try {
      await act(async () => { fireEvent.click(screen.getByRole("menuitem", { name: "Remove from saved" })); });
      expect(screen.getByRole("button", { name: "Undo" })).toBeInTheDocument();
      await act(() => vi.advanceTimersByTimeAsync(7999));
      expect(screen.getByRole("button", { name: "Undo" })).toBeInTheDocument();
      await act(() => vi.advanceTimersByTimeAsync(1));
      expect(screen.queryByRole("button", { name: "Undo" })).not.toBeInTheDocument();
      expect(screen.getByText(/Nothing saved yet/)).toBeInTheDocument();
      expect(api.pulseRestoreSaved).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("sends dwell after 8000 ms at least 60% visible, not at 7999", async () => {
    installMockIO();
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseAct.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);
    const card = await watchedCard();
    vi.useFakeTimers();
    try {
      trigger(card, DWELL_RATIO);
      await vi.advanceTimersByTimeAsync(7999);
      expect(api.pulseAct).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      expect(api.pulseAct).toHaveBeenCalledWith("post-1", "dwell");
      expect(api.pulseAct).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("resets the dwell timer on scroll-out", async () => {
    installMockIO();
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseAct.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);
    const card = await watchedCard();
    vi.useFakeTimers();
    try {
      trigger(card, DWELL_RATIO);
      await vi.advanceTimersByTimeAsync(4000);
      trigger(card, 0);
      trigger(card, DWELL_RATIO);
      await vi.advanceTimersByTimeAsync(7999);
      expect(api.pulseAct).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      expect(api.pulseAct).toHaveBeenCalledWith("post-1", "dwell");
      expect(api.pulseAct).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("a hidden document sends nothing", async () => {
    installMockIO();
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseAct.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);
    const card = await watchedCard();
    vi.useFakeTimers();
    try {
      setHidden(true);
      trigger(card, DWELL_RATIO);
      await vi.advanceTimersByTimeAsync(DWELL_MS);
      expect(api.pulseAct).not.toHaveBeenCalled();
      trigger(card, 0);
      setHidden(false);
      trigger(card, DWELL_RATIO);
      await vi.advanceTimersByTimeAsync(4000);
      setHidden(true);
      await vi.advanceTimersByTimeAsync(DWELL_MS);
      expect(api.pulseAct).not.toHaveBeenCalled();
    } finally {
      setHidden(false);
      vi.useRealTimers();
    }
  });

  it("sends nothing without IntersectionObserver", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseAct.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);
    expect(await screen.findByRole("listitem", { name: TITLE })).toBeInTheDocument();
    vi.useFakeTimers();
    try {
      await vi.advanceTimersByTimeAsync(DWELL_MS);
      expect(api.pulseAct).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  const REVIEW = post({
    id: "sugg-1",
    source: "Suggestion",
    title: "Wait for Export",
    summary: "3 of 5 report runs needed a fix",
    link: "",
    more: "```text\n3 of 5 report runs needed a fix.\n+ 3. wait for the file\n```",
    review: "Apply change",
  });

  it("a self-review card applies from its own button and shows the line", async () => {
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [REVIEW] });
    api.pulseReviewApply.mockResolvedValue({
      line: "report changed: one run in five tries it first. /skills changes can undo it.",
      page: { ...PAGE, feed: [] },
    });
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: "Wait for Export" });
    expect(within(card).getByText(/\+ 3\. wait for the file/)).toBeInTheDocument();
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    expect(within(card).queryByRole("menuitem", { name: "Copy as GitHub issue" })).toBeNull();
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("button", { name: "Apply change" }));
    expect(api.pulseReviewApply).toHaveBeenCalledWith("sugg-1");
    expect(api.pulseAct).not.toHaveBeenCalled();
    expect(
      await screen.findByText(
        "report changed: one run in five tries it first. /skills changes can undo it.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByRole("listitem", { name: "Wait for Export" })).toBeNull();
  });

  it("a refused apply keeps the card and says why", async () => {
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [REVIEW] });
    api.pulseReviewApply.mockRejectedValue(
      "This suggestion is no longer waiting. The next Sunday self-review proposes again.",
    );
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: "Wait for Export" });
    await userEvent.click(within(card).getByRole("button", { name: "Apply change" }));
    expect(
      await screen.findByText(
        "This suggestion is no longer waiting. The next Sunday self-review proposes again.",
      ),
    ).toBeInTheDocument();
    expect(api.getPulse).toHaveBeenCalledTimes(2);
  });

  it("a code idea saves, or copies as a GitHub issue", async () => {
    const idea = post({
      id: "sugg-2",
      source: "Suggestion",
      title: "Faster export",
      link: "",
      review: "Save idea",
      issue: true,
    });
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [idea] });
    api.pulseReviewIssue.mockResolvedValue({
      text: "## Faster export\n\nProblem: slow",
      copied: "Issue copied. Paste it on GitHub.",
    });
    const write = vi.fn<(text: string) => Promise<void>>().mockResolvedValue();
    Object.defineProperty(navigator, "clipboard", { value: { writeText: write }, configurable: true });
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: "Faster export" });
    expect(within(card).getByRole("button", { name: "Save idea" })).toBeInTheDocument();
    expect(within(card).queryByRole("button", { name: "Copy as GitHub issue" })).toBeNull();
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("menuitem", { name: "Copy as GitHub issue" }));
    expect(api.pulseReviewIssue).toHaveBeenCalledWith("sugg-2");
    expect(await screen.findByText("Issue copied. Paste it on GitHub.")).toBeInTheDocument();
    expect(write).toHaveBeenCalledWith("## Faster export\n\nProblem: slow");
  });
  it("a first look that fails shows the error, retries by itself and clears the error once posts load", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getPulse
        .mockRejectedValueOnce("The Pulse store is busy. Try again.")
        .mockResolvedValue(PAGE);
      render(<Pulse onRun={() => {}} />);
      expect(await screen.findByText("The Pulse store is busy. Try again.")).toBeInTheDocument();
      expect(screen.queryByRole("listitem", { name: TITLE })).not.toBeInTheDocument();
      expect(document.querySelectorAll(".skeleton")).toHaveLength(0);
      await vi.advanceTimersByTimeAsync(LOAD_RETRY_MS);
      expect(await screen.findByRole("listitem", { name: TITLE })).toBeInTheDocument();
      expect(screen.queryByText("The Pulse store is busy. Try again.")).not.toBeInTheDocument();
      expect(api.getPulse).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps retrying every 5 s while the first look keeps failing", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      api.getPulse.mockRejectedValue("offline");
      render(<Pulse onRun={() => {}} />);
      expect(await screen.findByText("offline")).toBeInTheDocument();
      await act(() => vi.advanceTimersByTimeAsync(LOAD_RETRY_MS));
      expect(api.getPulse).toHaveBeenCalledTimes(2);
      await act(() => vi.advanceTimersByTimeAsync(LOAD_RETRY_MS));
      expect(api.getPulse).toHaveBeenCalledTimes(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("the Saved tab shows placeholder rows while it loads", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseSaved.mockReturnValue(new Promise(() => {}));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(screen.getByRole("button", { name: "Saved", pressed: false }));
    const saved = screen.getByRole("list", { name: "Saved" });
    expect(saved).toHaveAttribute("aria-busy", "true");
    expect(saved.querySelectorAll(".skeleton")).toHaveLength(3);
  });

  it("the Saved tab shows the error and no placeholders when the list will not load", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseSaved.mockRejectedValue("Could not read the saved list.");
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(screen.getByRole("button", { name: "Saved", pressed: false }));
    expect(await screen.findByText("Could not read the saved list.")).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Saved" })).not.toBeInTheDocument();
  });

  it("shows a Try again button on initial load failure and loads posts when clicked", async () => {
    api.getPulse.mockRejectedValueOnce("The Pulse store is busy.").mockResolvedValueOnce(PAGE);
    render(<Pulse onRun={() => {}} />);
    expect(await screen.findByText("The Pulse store is busy.")).toBeInTheDocument();
    const retry = screen.getByRole("button", { name: "Try again" });
    await userEvent.click(retry);
    expect(await screen.findByRole("listitem", { name: TITLE })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });

  it("Edit feed instructions traps Tab inside the dialog, closes on Escape, and restores focus", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.getFeedPrompt.mockResolvedValue({ text: "Rust news", isDefault: false, note: "" });
    render(<Pulse onRun={() => {}} />);
    const openBtn = await screen.findByRole("button", { name: "Edit feed instructions" });
    await userEvent.click(openBtn);
    const dialog = await screen.findByRole("dialog", { name: "Edit feed instructions" });
    await vi.waitFor(() => expect(within(dialog).getByLabelText("What should your feed cover?")).toHaveValue("Rust news"));

    for (let i = 0; i < 6; i += 1) {
      await userEvent.tab();
      expect(dialog.contains(document.activeElement)).toBe(true);
    }

    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Edit feed instructions" })).not.toBeInTheDocument();
    expect(document.activeElement).toBe(openBtn);
  });

  it("SavedPage shows a quiet Try again button on load failure and recovers on click", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseSaved.mockRejectedValueOnce("Could not read the saved list.").mockResolvedValueOnce([]);
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(screen.getByRole("button", { name: "Saved", pressed: false }));
    expect(await screen.findByText("Could not read the saved list.")).toBeInTheDocument();
    expect(screen.getByText("Couldn’t load saved items.")).toBeInTheDocument();
    const retry = screen.getByRole("button", { name: "Try again" });
    expect(retry).toHaveClass("quiet");
    await userEvent.click(retry);
    expect(await screen.findByText(/Nothing saved yet/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Try again" })).not.toBeInTheDocument();
  });

  it("SavedPage shows the empty message instead of perpetual skeletons on a null response", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseSaved.mockResolvedValue(null as unknown as SavedFind[]);
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(screen.getByRole("button", { name: "Saved", pressed: false }));
    expect(await screen.findByText(/Nothing saved yet/)).toBeInTheDocument();
  });

  it("navigates the feed with j/k using roving tabindex and opens with Enter", async () => {
    const first = post({ id: "post-1", title: "First post", more: "Full first report" });
    const second = post({ id: "post-2", title: "Second post", why: "", more: "", link: "https://example.com/2" });
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [first, second] });
    api.pulseAct.mockResolvedValue({ ...PAGE, feed: [first, second] });
    render(<Pulse onRun={() => {}} />);

    const card1 = await screen.findByRole("listitem", { name: "First post" });
    const card2 = screen.getByRole("listitem", { name: "Second post" });
    expect(card1).toHaveAttribute("tabindex", "0");
    expect(card2).toHaveAttribute("tabindex", "-1");

    await userEvent.keyboard("j");
    expect(document.activeElement).toBe(card1);
    expect(card1).toHaveAttribute("data-selected", "true");

    await userEvent.keyboard("j");
    expect(document.activeElement).toBe(card2);
    expect(card2).toHaveAttribute("data-selected", "true");
    expect(card2).toHaveAttribute("tabindex", "0");
    expect(card1).toHaveAttribute("tabindex", "-1");

    // Clamps at the end of the list.
    await userEvent.keyboard("j");
    expect(document.activeElement).toBe(card2);

    // A link-only card with no expanded body opens its source on Enter.
    await userEvent.keyboard("{Enter}");
    expect(ext.openExternal).toHaveBeenCalledWith("https://example.com/2");
    expect(api.pulseAct).toHaveBeenCalledWith("post-2", "opened");

    await userEvent.keyboard("k");
    expect(document.activeElement).toBe(card1);
    expect(card1).toHaveAttribute("data-selected", "true");

    // A card with an expanded body opens and collapses on Enter.
    await userEvent.keyboard("{Enter}");
    expect(within(card1).getByText("Full first report")).toBeInTheDocument();
    expect(card1).toHaveClass("open");
    await userEvent.keyboard("{Enter}");
    expect(within(card1).queryByText("Full first report")).not.toBeInTheDocument();
    expect(card1).not.toHaveClass("open");
  });

  it("loves with l and saves with s on the active card", async () => {
    const initial = post({ id: "post-1", title: "First post", save: true, saved: false, loved: false });
    const lovedPost = post({ id: "post-1", title: "First post", save: true, saved: false, loved: true });
    const savedPost = post({ id: "post-1", title: "First post", save: true, saved: true, loved: true });
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [initial] });
    api.pulseAct.mockResolvedValueOnce({ ...PAGE, feed: [lovedPost] }).mockResolvedValueOnce({
      ...PAGE,
      feed: [savedPost],
    });
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: "First post" });
    await userEvent.keyboard("j");
    expect(document.activeElement).toBe(card);

    await userEvent.keyboard("l");
    expect(api.pulseAct).toHaveBeenNthCalledWith(1, "post-1", "love");
    expect(within(card).getByRole("button", { name: "Like" })).toHaveAttribute("aria-pressed", "true");

    await userEvent.keyboard("s");
    expect(api.pulseAct).toHaveBeenNthCalledWith(2, "post-1", "save");
    expect(await screen.findByRole("status")).toHaveTextContent("Saved. It's on the Saved page.");

    // Pressing s again when already saved is a no-op.
    await userEvent.keyboard("s");
    expect(api.pulseAct).toHaveBeenCalledTimes(2);
  });

  it("opens and closes the ? shortcut sheet and restores focus to the active card", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);

    const card = await screen.findByRole("listitem", { name: TITLE });
    await userEvent.keyboard("j");
    expect(document.activeElement).toBe(card);

    await userEvent.keyboard("?");
    const sheet = screen.getByRole("dialog", { name: "Pulse keyboard shortcuts" });
    for (const row of PULSE_SHORTCUTS) {
      expect(within(sheet).getByRole("row", { name: `${row.keys} ${row.action}` })).toBeInTheDocument();
    }

    await userEvent.keyboard("?");
    expect(screen.queryByRole("dialog", { name: "Pulse keyboard shortcuts" })).not.toBeInTheDocument();
    expect(document.activeElement).toBe(card);

    await userEvent.click(screen.getByRole("button", { name: "Keyboard shortcuts" }));
    expect(screen.getByRole("dialog", { name: "Pulse keyboard shortcuts" })).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Pulse keyboard shortcuts" })).not.toBeInTheDocument();
  });

  it("never fires shortcuts while typing in inputs, during IME composition, or on other tabs", async () => {
    api.getPulse.mockResolvedValue({ ...PAGE, feed: [post({ save: true })] });
    api.getFeedPrompt.mockResolvedValue({ text: "", isDefault: false, note: "" });
    render(
      <div>
        <input aria-label="Search field" />
        <div contentEditable suppressContentEditableWarning aria-label="Editable box" />
        <Pulse onRun={() => {}} />
      </div>,
    );

    const card = await screen.findByRole("listitem", { name: TITLE });

    // Typing inside <input> or contenteditable must not trigger shortcuts.
    const input = screen.getByLabelText("Search field");
    input.focus();
    fireEvent.keyDown(input, { key: "j" });
    fireEvent.keyDown(input, { key: "l" });
    fireEvent.keyDown(input, { key: "s" });
    fireEvent.keyDown(input, { key: "?" });
    expect(card).not.toHaveAttribute("data-selected");
    expect(api.pulseAct).not.toHaveBeenCalled();
    expect(screen.queryByRole("dialog", { name: "Pulse keyboard shortcuts" })).not.toBeInTheDocument();

    const editable = screen.getByLabelText("Editable box");
    editable.focus();
    fireEvent.keyDown(editable, { key: "j" });
    fireEvent.keyDown(editable, { key: "?" });
    expect(card).not.toHaveAttribute("data-selected");
    expect(screen.queryByRole("dialog", { name: "Pulse keyboard shortcuts" })).not.toBeInTheDocument();

    // IME composition (isComposing or keyCode 229) must not trigger shortcuts.
    (document.activeElement as HTMLElement | null)?.blur?.();
    fireEvent.keyDown(window, { key: "j", isComposing: true });
    fireEvent.keyDown(window, { key: "?", isComposing: true });
    fireEvent.keyDown(window, { key: "j", keyCode: 229 });
    expect(card).not.toHaveAttribute("data-selected");
    expect(screen.queryByRole("dialog", { name: "Pulse keyboard shortcuts" })).not.toBeInTheDocument();

    // Modified keys must not trigger single-key shortcuts.
    fireEvent.keyDown(window, { key: "l", ctrlKey: true });
    fireEvent.keyDown(window, { key: "s", metaKey: true });
    expect(api.pulseAct).not.toHaveBeenCalled();

    // Typing inside Edit feed instructions textarea must not trigger shortcuts.
    await userEvent.click(screen.getByRole("button", { name: "Edit feed instructions" }));
    const prompt = await screen.findByLabelText("What should your feed cover?");
    prompt.focus();
    fireEvent.keyDown(prompt, { key: "j" });
    fireEvent.keyDown(prompt, { key: "?" });
    expect(screen.queryByRole("dialog", { name: "Pulse keyboard shortcuts" })).not.toBeInTheDocument();
    await userEvent.keyboard("{Escape}");

    // Shortcuts must not fire on For You tab.
    await userEvent.click(screen.getByRole("button", { name: "For You" }));
    await userEvent.keyboard("j?");
    expect(screen.queryByRole("dialog", { name: "Pulse keyboard shortcuts" })).not.toBeInTheDocument();
  });

  it("shows posts from every area in the supplied order without feed controls", async () => {
    api.getPulse.mockResolvedValue({
      ...PAGE,
      feed: [
        post({ id: "rust", title: "Rust notes" }),
        post({ id: "food", title: "Pasta dough" }),
        post({ id: "older", title: "Earlier update", createdAt: NOW - DAY_MS }),
      ],
      today: 2,
    });
    render(<Pulse onRun={() => {}} />);
    expect(await screen.findByText("Rust notes")).toBeInTheDocument();
    const feed = screen.getByRole("list", { name: "Pulse feed" });
    const listed = Array.from(feed.children);
    expect(listed).toHaveLength(5);
    expect(listed[0]).toHaveTextContent("Rust notes");
    expect(listed[1]).toHaveTextContent("Pasta dough");
    expect(listed[2]).toHaveTextContent(DAY_END);
    expect(listed[3]).toHaveTextContent("Yesterday");
    expect(listed[4]).toHaveTextContent("Earlier update");
    expect(screen.queryByRole("toolbar", { name: "Filter by area" })).not.toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Variety" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Balanced" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "More variety" })).not.toBeInTheDocument();
  });

  it("More like this on a feed post records the signal", async () => {
    api.getPulse.mockResolvedValue(PAGE);
    api.pulseAct.mockResolvedValue(PAGE);
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: TITLE });
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("menuitem", { name: "More like this" }));
    expect(api.pulseAct).toHaveBeenCalledWith("post-1", "moreLike");
    expect(MORE_LIKE_POST_NOTE).toContain("posts");
  });
});

// The day rows come from each post's own timestamp in the viewer's zone, not
// from `page.today` (the backend's curated count). Times here are local
// wall-clock times, so every check holds whatever zone the tests run in.
describe("Pulse day groups", () => {
  /** Dec 29, 2026, 10:29 PM local: the moment of the report this fixes. */
  const REPORTED = at(2026, 12, 29, 22, 29);
  const DIVIDER = `--- ${DAY_END} ---`;

  const today = (n: number, over: Partial<PulsePost> = {}) =>
    post({ id: `t${n}`, title: `Today ${n}`, createdAt: at(2026, 12, 29, n), ...over });
  const yesterday = (n: number, over: Partial<PulsePost> = {}) =>
    post({ id: `y${n}`, title: `Yesterday ${n}`, createdAt: at(2026, 12, 28, n), ...over });
  const sunday = (n: number, over: Partial<PulsePost> = {}) =>
    post({ id: `s${n}`, title: `Sunday ${n}`, createdAt: at(2026, 12, 27, n), ...over });
  const page = (feed: PulsePost[], curated = feed.length): PulsePage => ({
    ...PAGE,
    feed,
    today: curated,
  });

  beforeEach(() => {
    resetMocks();
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(REPORTED);
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("shows all 20 of today's posts above That's all for today, and only older posts below", async () => {
    const alert = today(9, {
      id: "alert",
      title: "Winter Storm Warning",
      source: "NWS",
      weatherKind: "alert",
      weatherSeverity: "Severe",
      weatherAlertActive: true,
    });
    const game = { source: "Helldivers 2" };
    // The backend's order: its curated twelve (two per source at most), then
    // "older", where it puts the same source's third and fourth posts and
    // today's overflow in among the earlier days.
    const curated = [alert, today(1, game), today(2, game), ...[5, 6, 7, 8, 10, 11, 12, 13, 14].map((n) => today(n))];
    const rest = [
      yesterday(8),
      today(3, game),
      sunday(10),
      today(4, game),
      yesterday(20),
      ...[15, 16, 17, 18, 19, 20].map((n) => today(n)),
      sunday(15),
    ];
    api.getPulse.mockResolvedValue(page([...curated, ...rest], curated.length));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Sunday 15" });

    const todays = [
      "Winter Storm Warning",
      ...[1, 2, 5, 6, 7, 8, 10, 11, 12, 13, 14, 3, 4, 15, 16, 17, 18, 19, 20].map((n) => `Today ${n}`),
    ];
    expect(todays).toHaveLength(20);
    expect(rows()).toEqual([
      ...todays,
      DIVIDER,
      "# Yesterday",
      "Yesterday 20",
      "Yesterday 8",
      "# Sunday, Dec 27",
      "Sunday 15",
      "Sunday 10",
    ]);
    expect(screen.getAllByRole("separator")).toHaveLength(1);
    const end = screen.getByRole("separator", { name: DAY_END });
    const before = (el: Element) =>
      Boolean(el.compareDocumentPosition(end) & Node.DOCUMENT_POSITION_FOLLOWING);
    for (const title of todays) {
      expect(before(screen.getByRole("listitem", { name: title }))).toBe(true);
    }
    for (const title of ["Yesterday 20", "Yesterday 8", "Sunday 15", "Sunday 10"]) {
      expect(before(screen.getByRole("listitem", { name: title }))).toBe(false);
    }
    // All four posts from the one source are today's.
    for (const n of [1, 2, 3, 4]) {
      const card = screen.getByRole("listitem", { name: `Today ${n}` });
      expect(before(card)).toBe(true);
    }
  });

  it("loading shows the skeleton only", () => {
    api.getPulse.mockReturnValue(new Promise(() => {}));
    const { container } = render(<Pulse onRun={() => {}} />);
    const feed = screen.getByRole("list", { name: "Pulse feed" });
    expect(feed).toHaveAttribute("aria-busy", "true");
    expect(rows()).toEqual(["…", "…", "…"]);
    expect(screen.queryByRole("separator")).not.toBeInTheDocument();
    expect(container.querySelector(".day-head, .day-empty")).toBeNull();
  });

  it("an empty feed shows the empty state and no day rows", async () => {
    api.getPulse.mockResolvedValue(page([]));
    render(<Pulse onRun={() => {}} onOpenInterests={() => {}} />);
    expect(await screen.findByText(FEED_EMPTY)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: ADD_INTERESTS })).toBeInTheDocument();
    expect(rows()).toEqual([]);
    expect(screen.queryByText(NO_POSTS_TODAY)).not.toBeInTheDocument();
  });

  it("with nothing posted today, says so once and starts at the older day's heading", async () => {
    // The backend still calls both posts its curated set: under 24 hours old.
    api.getPulse.mockResolvedValue(page([yesterday(23), sunday(9)], 1));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Yesterday 23" });
    expect(rows()).toEqual([
      `(${NO_POSTS_TODAY})`,
      "# Yesterday",
      "Yesterday 23",
      "# Sunday, Dec 27",
      "Sunday 9",
    ]);
    expect(screen.queryByRole("separator")).not.toBeInTheDocument();
    expect(screen.getByText(NO_POSTS_TODAY)).not.toHaveAttribute("role");
  });

  it("a feed that is all today has no divider, with more than 12 posts and one source", async () => {
    const feed = Array.from({ length: 14 }, (_, i) => today(i + 1, { source: "Rust Blog" }));
    api.getPulse.mockResolvedValue(page(feed, 12));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Today 14" });
    expect(rows()).toEqual(feed.map((p) => p.title));
    expect(screen.queryByRole("separator")).not.toBeInTheDocument();
    expect(screen.queryByText(DAY_END)).not.toBeInTheDocument();
  });

  it("an earlier day's post the backend ranked first still goes below the divider", async () => {
    // 11 PM yesterday is under 24 hours old, so the backend curates it as "today".
    api.getPulse.mockResolvedValue(page([yesterday(23), today(9), today(1)], 3));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Yesterday 23" });
    expect(rows()).toEqual(["Today 9", "Today 1", DIVIDER, "# Yesterday", "Yesterday 23"]);
  });

  it("a post with no usable date goes last under Date unavailable", async () => {
    api.getPulse.mockResolvedValue(
      page([post({ id: "undated", title: "No date", createdAt: 0 }), today(9), yesterday(9)]),
    );
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "No date" });
    expect(rows()).toEqual([
      "Today 9",
      DIVIDER,
      "# Yesterday",
      "Yesterday 9",
      "# Date unavailable",
      "No date",
    ]);
  });

  it("when today ends at the page boundary, the divider waits for the older post", async () => {
    installMockIO();
    const feed = [
      ...Array.from({ length: PAGE_SIZE }, (_, i) => today(i + 1)),
      yesterday(9),
    ];
    api.getPulse.mockResolvedValue(page(feed, PAGE_SIZE));
    const { container } = render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: `Today ${PAGE_SIZE}` });
    // Ten posts and the loading row: no divider or heading hangs above it.
    expect(rows()).toEqual([...feed.slice(0, PAGE_SIZE).map((p) => p.title), "…"]);
    expect(screen.queryByRole("separator")).not.toBeInTheDocument();
    expect(container.querySelector(".day-head")).toBeNull();

    const end = container.querySelector("li.feed-card.skeleton")!;
    await vi.waitFor(() => expect(observers.some((o) => o.els.has(end))).toBe(true));
    act(() => trigger(end, 1));
    await screen.findByRole("listitem", { name: "Yesterday 9" });
    expect(rows()).toEqual([
      ...feed.slice(0, PAGE_SIZE).map((p) => p.title),
      DIVIDER,
      "# Yesterday",
      "Yesterday 9",
    ]);
  });

  it("a day that runs past the page keeps one heading when the next page loads", async () => {
    installMockIO();
    const older = Array.from({ length: PAGE_SIZE + 2 }, (_, i) => yesterday(23 - i));
    api.getPulse.mockResolvedValue(page([today(9), ...older]));
    const { container } = render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Yesterday 23" });
    expect(rows()).toEqual([
      "Today 9",
      DIVIDER,
      "# Yesterday",
      ...older.slice(0, PAGE_SIZE - 1).map((p) => p.title),
      "…",
    ]);

    const end = container.querySelector("li.feed-card.skeleton")!;
    await vi.waitFor(() => expect(observers.some((o) => o.els.has(end))).toBe(true));
    act(() => trigger(end, 1));
    await screen.findByRole("listitem", { name: older.at(-1)!.title });
    expect(rows()).toEqual(["Today 9", DIVIDER, "# Yesterday", ...older.map((p) => p.title)]);
    expect(screen.getAllByRole("heading", { name: "Yesterday" })).toHaveLength(1);
    expect(screen.getAllByRole("separator")).toHaveLength(1);
  });

  it("at local midnight today's posts move under Yesterday, keeping focus, the open card and the page count", async () => {
    installMockIO();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.setSystemTime(at(2026, 12, 29, 23, 58));
    const feed = [
      today(21, { more: "The full report." }),
      // The last and first milliseconds either side of midnight.
      today(23, { id: "last-ms", title: "Last ms of Dec 29", createdAt: at(2026, 12, 29, 23, 59, 59, 999) }),
      ...Array.from({ length: PAGE_SIZE }, (_, i) => today(i + 1)),
      yesterday(9),
    ];
    api.getPulse.mockResolvedValue(page(feed));
    const { container } = render(<Pulse onRun={() => {}} />);
    const open = await screen.findByRole("listitem", { name: "Today 21" });
    // Load the second page, open a card and focus another.
    const end = container.querySelector("li.feed-card.skeleton")!;
    await vi.waitFor(() => expect(observers.some((o) => o.els.has(end))).toBe(true));
    act(() => trigger(end, 1));
    await screen.findByRole("listitem", { name: "Yesterday 9" });
    await userEvent.click(within(open).getByRole("button", { name: "Show more" }));
    expect(within(open).getByText("The full report.")).toBeInTheDocument();
    const focused = screen.getByRole("listitem", { name: "Today 3" });
    act(() => focused.focus());
    blurOnMove();
    expect(rows()).toEqual([
      "Today 21",
      "Last ms of Dec 29",
      ...Array.from({ length: PAGE_SIZE }, (_, i) => `Today ${i + 1}`),
      `--- ${DAY_END} ---`,
      "# Yesterday",
      "Yesterday 9",
    ]);

    // The poll right at midnight brings a post made at 00:00:00.000.
    const firstMs = post({ id: "first-ms", title: "First ms of Dec 30", createdAt: at(2026, 12, 30, 0) });
    api.getPulse.mockResolvedValue(page([firstMs, ...feed]));
    await act(() => vi.advanceTimersByTimeAsync(3 * 60_000));
    await screen.findByRole("listitem", { name: "First ms of Dec 30" });
    expect(rows()).toEqual([
      "First ms of Dec 30",
      `--- ${DAY_END} ---`,
      "# Yesterday",
      "Last ms of Dec 29",
      "Today 21",
      ...Array.from({ length: PAGE_SIZE }, (_, i) => `Today ${PAGE_SIZE - i}`),
      "# Monday, Dec 28",
      "Yesterday 9",
    ]);
    // Same card elements, moved: focus, the open report and the page count stay.
    expect(screen.getByRole("listitem", { name: "Today 3" })).toBe(focused);
    expect(focused).toHaveFocus();
    expect(within(open).getByText("The full report.")).toBeInTheDocument();
    expect(container.querySelector("li.feed-card.skeleton")).toBeNull();
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  it("a regroup that moves the selected card past the page count keeps it on the page, focused", async () => {
    installMockIO();
    // Oldest first from the backend, so newest-first under Yesterday turns the order around.
    const feed = Array.from({ length: 22 }, (_, i) => today(i + 1));
    api.getPulse.mockResolvedValue(page(feed));
    const { container } = render(<Pulse onRun={() => {}} />);
    const focused = await screen.findByRole("listitem", { name: "Today 5" });
    expect(rows()).toEqual([...feed.slice(0, PAGE_SIZE).map((p) => p.title), "…"]);
    act(() => focused.focus());
    blurOnMove();

    vi.setSystemTime(at(2026, 12, 30, 7));
    act(() => void window.dispatchEvent(new Event("focus")));
    // "Today 5" is now 18th. The page grows just far enough to keep it.
    expect(rows()).toEqual([
      `(${NO_POSTS_TODAY})`,
      "# Yesterday",
      ...Array.from({ length: 18 }, (_, i) => `Today ${22 - i}`),
      "…",
    ]);
    expect(screen.getByRole("listitem", { name: "Today 5" })).toBe(focused);
    expect(focused).toHaveFocus();
    expect(focused).toHaveAttribute("tabindex", "0");

    // The next page still loads from there.
    const end = container.querySelector("li.feed-card.skeleton")!;
    await vi.waitFor(() => expect(observers.some((o) => o.els.has(end))).toBe(true));
    act(() => trigger(end, 1));
    await screen.findByRole("listitem", { name: "Today 1" });
    expect(rows()).toEqual([
      `(${NO_POSTS_TODAY})`,
      "# Yesterday",
      ...Array.from({ length: 22 }, (_, i) => `Today ${22 - i}`),
    ]);
    expect(focused).toHaveFocus();
    vi.restoreAllMocks();
  });

  it("regrouping leaves focus alone when it is outside the feed", async () => {
    api.getPulse.mockResolvedValue(page([today(20), today(9), yesterday(9)]));
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: "Today 9" });
    act(() => card.focus());
    const elsewhere = screen.getByRole("button", { name: "Keyboard shortcuts" });
    act(() => elsewhere.focus());
    blurOnMove();
    vi.setSystemTime(at(2026, 12, 30, 7));
    act(() => void window.dispatchEvent(new Event("focus")));
    expect(rows().slice(0, 4)).toEqual([`(${NO_POSTS_TODAY})`, "# Yesterday", "Today 20", "Today 9"]);
    expect(elsewhere).toHaveFocus();

    // Focus dropped to nothing (a click on empty space) is also left alone.
    act(() => card.focus());
    act(() => card.blur());
    await act(async () => {});
    vi.setSystemTime(at(2026, 12, 31, 7));
    act(() => void window.dispatchEvent(new Event("focus")));
    expect(rows()[1]).toBe("# Tuesday, Dec 29");
    expect(document.body).toHaveFocus();
    vi.restoreAllMocks();
  });

  it("at midnight with nothing new and a failing refresh, regroups the loaded posts into the empty-today state", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    vi.setSystemTime(at(2026, 12, 29, 23, 59, 30));
    api.getPulse.mockResolvedValueOnce(page([today(20), today(9), yesterday(9)]));
    api.getPulse.mockRejectedValue(new Error("offline"));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Today 20" });
    expect(rows()).toEqual(["Today 20", "Today 9", `--- ${DAY_END} ---`, "# Yesterday", "Yesterday 9"]);

    await act(() => vi.advanceTimersByTimeAsync(31_000));
    expect(rows()).toEqual([
      `(${NO_POSTS_TODAY})`,
      "# Yesterday",
      "Today 20",
      "Today 9",
      "# Monday, Dec 28",
      "Yesterday 9",
    ]);
    // The refresh that failed says nothing: the loaded posts stay, silently.
    await act(() => vi.advanceTimersByTimeAsync(REFRESH_MS));
    expect(api.getPulse.mock.calls.length).toBeGreaterThan(1);
    expect(rows()).toHaveLength(6);
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    vi.useRealTimers();
  });

  it("back from sleep days later, regroups on focus without waiting for a refresh", async () => {
    api.getPulse.mockResolvedValue(page([today(20), yesterday(9)]));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Today 20" });
    expect(rows()).toEqual(["Today 20", `--- ${DAY_END} ---`, "# Yesterday", "Yesterday 9"]);
    const looks = api.getPulse.mock.calls.length;

    // Three days pass with no timer run, as in a sleeping laptop.
    vi.setSystemTime(at(2027, 1, 1, 8));
    act(() => void window.dispatchEvent(new Event("focus")));
    expect(rows()).toEqual([
      `(${NO_POSTS_TODAY})`,
      "# Tuesday, Dec 29, 2026",
      "Today 20",
      "# Monday, Dec 28, 2026",
      "Yesterday 9",
    ]);
    expect(api.getPulse.mock.calls.length).toBe(looks);
  });

  it("back from a hidden window, regroups when it shows again", async () => {
    api.getPulse.mockResolvedValue(page([today(20), yesterday(9)]));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Today 20" });
    try {
      act(() => setHidden(true));
      vi.setSystemTime(at(2026, 12, 30, 7));
      expect(rows()[0]).toBe("Today 20");
      act(() => setHidden(false));
      expect(rows().slice(0, 3)).toEqual([`(${NO_POSTS_TODAY})`, "# Yesterday", "Today 20"]);
    } finally {
      setHidden(false);
    }
  });

  it("an active alert from an earlier day leads under Active alerts, with Today headed below it", async () => {
    const storm = yesterday(18, {
      id: "storm",
      title: "Ice Storm Warning",
      source: "NWS",
      weatherKind: "alert",
      weatherSeverity: "Severe",
      weatherAlertActive: true,
    });
    const expired = yesterday(6, {
      id: "expired",
      title: "Wind Advisory",
      source: "NWS",
      weatherKind: "alert",
      weatherAlertActive: false,
    });
    api.getPulse.mockResolvedValue(page([storm, today(9), expired, yesterday(12)]));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Ice Storm Warning" });
    expect(rows()).toEqual([
      "# Active alerts",
      "Ice Storm Warning",
      "# Today",
      "Today 9",
      `--- ${DAY_END} ---`,
      "# Yesterday",
      "Yesterday 12",
      "Wind Advisory",
    ]);
  });

  it("once the alert expires, the next page puts it back under its own day", async () => {
    const storm = yesterday(18, { id: "storm", title: "Ice Storm Warning", weatherKind: "alert", weatherAlertActive: true });
    api.getPulse.mockResolvedValue(page([storm, yesterday(12)]));
    api.pulseAct.mockResolvedValue(page([{ ...storm, weatherAlertActive: false }, yesterday(12)]));
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: "Ice Storm Warning" });
    // No posts today: the line sits where Today would, under the alerts.
    expect(rows()).toEqual([
      "# Active alerts",
      "Ice Storm Warning",
      `(${NO_POSTS_TODAY})`,
      "# Yesterday",
      "Yesterday 12",
    ]);
    await userEvent.click(within(card).getByRole("button", { name: "Like" }));
    await vi.waitFor(() =>
      expect(rows()).toEqual([`(${NO_POSTS_TODAY})`, "# Yesterday", "Ice Storm Warning", "Yesterday 12"]),
    );
  });

  it("hiding the last post from today switches to the empty-today state, and Undo brings the mix back", async () => {
    const last = today(9, { topic: "Rust" });
    const mixed = page([last, yesterday(9)]);
    api.getPulse.mockResolvedValue(mixed);
    api.pulseAct.mockImplementation(async (_id, what) =>
      what === "undoLess" ? mixed : page([yesterday(9)]),
    );
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: "Today 9" });
    expect(rows()).toEqual(["Today 9", `--- ${DAY_END} ---`, "# Yesterday", "Yesterday 9"]);

    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("menuitem", { name: "Less of Rust" }));
    await vi.waitFor(() =>
      expect(rows()).toEqual([`(${NO_POSTS_TODAY})`, "# Yesterday", "Yesterday 9"]),
    );
    expect(screen.queryByRole("separator")).not.toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("t9", "undoLess");
    await vi.waitFor(() =>
      expect(rows()).toEqual(["Today 9", `--- ${DAY_END} ---`, "# Yesterday", "Yesterday 9"]),
    );
  });

  it("dismissing or snoozing the last post from today leaves no empty heading or divider", async () => {
    const last = today(9, { snooze: true });
    api.getPulse.mockResolvedValue(page([last, yesterday(9), sunday(9)]));
    api.pulseAct.mockImplementation(async (_id, what) =>
      what === "snooze" ? page([yesterday(9), sunday(9)]) : page([sunday(9)]),
    );
    render(<Pulse onRun={() => {}} />);
    const card = await screen.findByRole("listitem", { name: "Today 9" });
    await userEvent.click(within(card).getByRole("button", { name: "More" }));
    await userEvent.click(within(card).getByRole("menuitem", { name: "Snooze" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("t9", "snooze");
    await vi.waitFor(() =>
      expect(rows()).toEqual([
        `(${NO_POSTS_TODAY})`,
        "# Yesterday",
        "Yesterday 9",
        "# Sunday, Dec 27",
        "Sunday 9",
      ]),
    );
    // Dismissing a whole earlier day takes its heading with it.
    const older = screen.getByRole("listitem", { name: "Yesterday 9" });
    await userEvent.click(within(older).getByRole("button", { name: "Dismiss" }));
    expect(api.pulseAct).toHaveBeenLastCalledWith("y9", "dismiss");
    await vi.waitFor(() =>
      expect(rows()).toEqual([`(${NO_POSTS_TODAY})`, "# Sunday, Dec 27", "Sunday 9"]),
    );
  });

  it("j and k step through the displayed order, over the day rows", async () => {
    // Backend order differs from what shows: an older post leads, a day is out of time order.
    api.getPulse.mockResolvedValue(page([yesterday(6), today(9), sunday(9), yesterday(20), today(1)]));
    render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Sunday 9" });
    const shown = ["Today 9", "Today 1", "Yesterday 20", "Yesterday 6", "Sunday 9"];
    expect(rows()).toEqual([
      "Today 9",
      "Today 1",
      `--- ${DAY_END} ---`,
      "# Yesterday",
      "Yesterday 20",
      "Yesterday 6",
      "# Sunday, Dec 27",
      "Sunday 9",
    ]);
    const feed = screen.getByRole("list", { name: "Pulse feed" });
    // One tab stop: the first displayed card. Day rows are never tab stops.
    expect(Array.from(feed.querySelectorAll("li[tabindex='0']")).map((li) => li.getAttribute("aria-label"))).toEqual([
      "Today 9",
    ]);
    expect(feed.querySelectorAll(".day-end[tabindex], .day-head[tabindex], .day-empty[tabindex]")).toHaveLength(0);

    for (const title of shown) {
      await userEvent.keyboard("j");
      expect(screen.getByRole("listitem", { name: title })).toHaveFocus();
    }
    await userEvent.keyboard("j");
    expect(screen.getByRole("listitem", { name: "Sunday 9" })).toHaveFocus();
    for (const title of [...shown].reverse().slice(1)) {
      await userEvent.keyboard("k");
      expect(screen.getByRole("listitem", { name: title })).toHaveFocus();
    }
    // The DOM order of the cards is the displayed order.
    expect(
      Array.from(feed.querySelectorAll("[data-card-id]")).map((li) => li.getAttribute("aria-label")),
    ).toEqual(shown);
  });

  it("a deep link pages to the post's displayed place, not its place in the backend list", async () => {
    installMockIO();
    // First in the backend's list, last on the page: it is the oldest.
    const target = sunday(9);
    const feed = [target, ...Array.from({ length: PAGE_SIZE + 2 }, (_, i) => today(i + 1))];
    api.getPulse.mockResolvedValue(page(feed));
    const { rerender } = render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Today 1" });
    expect(screen.queryByRole("listitem", { name: "Sunday 9" })).not.toBeInTheDocument();
    expect(rows()).toHaveLength(PAGE_SIZE + 1);

    rerender(<Pulse onRun={() => {}} focus={{ id: "s9", n: 1 }} />);
    const card = await screen.findByRole("listitem", { name: "Sunday 9" });
    await vi.waitFor(() => expect(card).toHaveFocus());
    expect(rows()).toEqual([
      ...feed.slice(1).map((p) => p.title),
      `--- ${DAY_END} ---`,
      "# Sunday, Dec 27",
      "Sunday 9",
    ]);
  });

  it("Saved, For You and 3D Prints do not get day rows", async () => {
    api.getPulse.mockResolvedValue(page([today(9), yesterday(9)]));
    api.pulseSaved.mockResolvedValue([]);
    const { container } = render(<Pulse onRun={() => {}} />);
    await screen.findByRole("listitem", { name: "Today 9" });
    expect(container.querySelectorAll(".day-end, .day-head")).toHaveLength(2);
    await userEvent.click(screen.getByRole("button", { name: "For You" }));
    expect(container.querySelectorAll(".day-end, .day-head, .day-empty")).toHaveLength(0);
    expect(screen.getByRole("listitem", { name: "I can tidy the workboard" })).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Saved", pressed: false }));
    expect(await screen.findByText(/Nothing saved yet/)).toBeInTheDocument();
    expect(container.querySelectorAll(".day-end, .day-head, .day-empty")).toHaveLength(0);
  });
});
