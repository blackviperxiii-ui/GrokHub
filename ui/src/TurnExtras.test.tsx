import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { ChatEvent } from "./api";
import rawCss from "./styles.css?raw";
const css = rawCss.replace(/\r\n/g, "\n");
import { EvidenceCard, FindingsCard, ModelLine, RecapCard } from "./TurnExtras";

type FindingsEvent = Extract<ChatEvent, { kind: "findings" }>;
type RecapEvent = Extract<ChatEvent, { kind: "recap" }>;
type EvidenceEvent = Extract<ChatEvent, { kind: "evidence" }>;

const FINDINGS: FindingsEvent = {
  kind: "findings",
  items: [
    { severity: "high", text: "Port 53 is taken by another service" },
    { severity: "low", text: "20 boot errors" },
  ],
  fixes: [
    { label: "Fix port 53 conflict", prompt: "Fix port 53 conflict: Stop the other service" },
    { label: "Explain all", prompt: "Explain all: Explain each finding" },
  ],
  doAll: null,
};

const RECAP: RecapEvent = {
  kind: "recap",
  body: "All fixed.",
  lines: [
    { status: "done", text: "Chips scrubbed" },
    { status: "partly", text: "Pulse noise tamed" },
    { status: "notDone", text: "Soul file" },
  ],
  needsYou: ["Restart the app"],
  undo: ["Settings, Backups"],
  steps: [
    { title: "read_file", failed: false },
    { title: "run_command", failed: true },
  ],
};

const EVIDENCE: EvidenceEvent = {
  kind: "evidence",
  summary: "Evidence · Turn 2 · verified · Fix the port",
  goal: "Fix the port",
  goalDetail: "",
  plan: ["verify: port binds"],
  actions: ["Stopped the other service"],
  checks: ["Port 53 answers"],
  changes: [],
  confidence: "verified",
  recovery: "unavailable",
  toolRanNotVerified: false,
};

describe("ModelLine", () => {
  it("renders a badge with the model name and no Answered by sentence", () => {
    const { container } = render(<ModelLine text="Qwen3-Coder 30B" />);
    const badge = container.querySelector('[data-role="model-badge"]');
    expect(badge).toHaveTextContent("Qwen3-Coder 30B");
    expect(badge).toHaveClass("badge", "model-badge");
    expect(container.querySelector('[data-role="model-line"]')?.textContent).not.toMatch(
      /Answered by/,
    );
    expect(badge?.getAttribute("data-under-bar")).toBeNull();
  });

  it("marks under-bar only when underBar is true", () => {
    const { container, rerender } = render(<ModelLine text="Qwen3-Coder 14B" underBar />);
    expect(container.querySelector('[data-role="model-badge"]')).toHaveAttribute(
      "data-under-bar",
      "true",
    );
    rerender(<ModelLine text="Qwen3-Coder 30B" underBar={false} />);
    expect(
      container.querySelector('[data-role="model-badge"]')?.getAttribute("data-under-bar"),
    ).toBeNull();
  });

  it("keeps the badge markup and the rules that paint it exactly as they were", () => {
    const { container } = render(<ModelLine text="Grok 4.7" />);
    const wrap = container.querySelector(".model-badge-wrap");
    expect(wrap).toHaveAttribute("data-role", "model-line");
    const badge = wrap?.querySelector('[data-role="model-badge"]');
    expect(badge?.tagName).toBe("SPAN");
    expect(badge?.className).toBe("badge model-badge");

    const body = (selector: string) => {
      const start = css.indexOf(`\n${selector} {`);
      expect(start).toBeGreaterThanOrEqual(0);
      return css.slice(css.indexOf("{", start) + 1, css.indexOf("}", start)).trim();
    };
    expect(body(".badge")).toBe(
      [
        "font-size: var(--font-caption);",
        "border: 1px solid var(--border);",
        "border-radius: 999px;",
        "padding: 0 8px;",
      ].join("\n  "),
    );
    expect(body(".badge.model-badge")).toBe(
      [
        "font-size: var(--font-badge);",
        "color: var(--muted);",
        "border-color: var(--border);",
        "max-width: 100%;",
        "overflow: hidden;",
        "text-overflow: ellipsis;",
        "white-space: nowrap;",
      ].join("\n  "),
    );
    expect(body(".model-badge-wrap")).toBe(
      [
        "display: flex;",
        "flex-wrap: wrap;",
        "align-items: center;",
        "gap: 8px;",
        "margin: 2px 0 8px;",
      ].join("\n  "),
    );
  });

  it("keeps non-routing warnings beside the badge", () => {
    const { container } = render(
      <ModelLine
        text="Gemma 4 E2B"
        warning="The picture wasn't read: the model that answered on this computer can't see pictures."
      />,
    );
    expect(container.querySelector('[data-role="model-badge"]')).toHaveTextContent("Gemma 4 E2B");
    expect(container.querySelector('[data-role="model-warning"]')).toHaveTextContent(
      "The picture wasn't read: the model that answered on this computer can't see pictures.",
    );
  });
});

describe("FindingsCard", () => {
  it("renders the findings and toggle chips; a chip selects without applying", async () => {
    const onFix = vi.fn();
    render(<FindingsCard event={FINDINGS} onFix={onFix} />);
    expect(screen.getByText("Findings from this run")).toBeVisible();
    expect(screen.getByText("Port 53 is taken by another service")).toBeVisible();
    expect(screen.getByText("high")).toBeVisible();
    const pill = screen.getByRole("button", { name: "Fix port 53 conflict" });
    expect(pill).toHaveAttribute("aria-pressed", "false");
    expect(screen.getByRole("button", { name: "Run selected (0)" })).toBeDisabled();
    await userEvent.click(pill);
    expect(pill).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Run selected (1)" })).toBeEnabled();
    expect(onFix).not.toHaveBeenCalled();
  });

  it("toggles several chips and runs the selected prompts in card order", async () => {
    const onFix = vi.fn();
    render(<FindingsCard event={FINDINGS} onFix={onFix} />);
    await userEvent.click(screen.getByRole("button", { name: "Explain all" }));
    await userEvent.click(screen.getByRole("button", { name: "Fix port 53 conflict" }));
    expect(screen.getByRole("button", { name: "Fix port 53 conflict" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByRole("button", { name: "Explain all" })).toHaveAttribute("aria-pressed", "true");
    await userEvent.click(screen.getByRole("button", { name: "Run selected (2)" }));
    expect(onFix).toHaveBeenCalledWith(
      "Fix port 53 conflict: Stop the other service\nExplain all: Explain each finding",
    );
  });

  it("offers Do all from the event batch or every fix, and Dismiss sets the card aside", async () => {
    const onFix = vi.fn();
    const { unmount } = render(
      <FindingsCard event={{ ...FINDINGS, doAll: ["Fix 1/2", "Fix 2/2"] }} onFix={onFix} />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Do all" }));
    expect(onFix).toHaveBeenCalledWith("Fix 1/2\nFix 2/2");
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText("Findings from this run")).toBeNull();
    unmount();
    render(<FindingsCard event={FINDINGS} onFix={onFix} />);
    await userEvent.click(screen.getByRole("button", { name: "Do all" }));
    expect(onFix).toHaveBeenLastCalledWith(
      "Fix port 53 conflict: Stop the other service\nExplain all: Explain each finding",
    );
  });
});

describe("RecapCard", () => {
  it("renders the tally, the marks, what needs you, and the steps fold", async () => {
    render(<RecapCard event={RECAP} />);
    expect(screen.getByText("FINISHED")).toBeVisible();
    expect(screen.getByText("1 of 3 done")).toBeVisible();
    expect(screen.getByText("Chips scrubbed")).toBeVisible();
    expect(screen.getByText("Restart the app")).toBeVisible();
    expect(screen.getByText("Settings, Backups")).toBeVisible();
    expect(screen.queryByText("read_file")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Show details" }));
    expect(screen.getByText("read_file")).toBeVisible();
    expect(screen.getByText("run_command")).toBeVisible();
  });
});

describe("EvidenceCard", () => {
  it("starts closed on its summary and opens into its sections", async () => {
    render(<EvidenceCard event={EVIDENCE} />);
    expect(screen.getByText("Evidence · Turn 2 · verified · Fix the port")).toBeVisible();
    expect(screen.queryByText("Plan status")).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: /Evidence · Turn 2/ }));
    expect(screen.getByText("Plan status")).toBeVisible();
    expect(screen.getByText("verify: port binds")).toBeVisible();
    expect(screen.getByText("Port 53 answers")).toBeVisible();
    expect(screen.getByText("verified")).toBeVisible();
  });

  it("warns when tools ran but the goal was not verified", async () => {
    render(<EvidenceCard event={{ ...EVIDENCE, toolRanNotVerified: true }} />);
    await userEvent.click(screen.getByRole("button", { name: /Evidence · Turn 2/ }));
    expect(screen.getByText("A successful tool is not proof the goal succeeded.")).toBeVisible();
  });
});
