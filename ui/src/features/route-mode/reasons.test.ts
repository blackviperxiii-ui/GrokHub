import { describe, expect, it } from "vitest";
import {
  ROUTE_REASON_CODES,
  ROUTE_WHY,
  ROUTE_WHY_FALLBACK,
  pillLabel,
  routeWhy,
  savedLine,
  showCloudUnsignedNote,
} from "./reasons";

describe("route why tooltip", () => {
  it.each(ROUTE_REASON_CODES)("maps %s to plain English", (code) => {
    expect(routeWhy(code)).toBe(ROUTE_WHY[code]);
    expect(routeWhy(code)).not.toMatch(/VRAM|quant|GPU/i);
  });

  // `cost_aware_tests.rs` holds the router to the same words.
  it.each([
    ["cost:local_warm", "Ran locally — this computer could handle it."],
    ["cost:free_local_cold", "Used a free cloud model — local model wasn't loaded."],
    ["cost:free_local_limit", "Used a free cloud model — task exceeded the local limit."],
    ["cost:free_local_busy", "Used a free cloud model — this computer was busy."],
    ["cost:frontier_hard", "Used frontier — this task needs a stronger model."],
    ["cost:frontier_free_quota", "Used frontier — free requests are used up or saved for larger tasks."],
    ["cost:escalate_free_rate_limit", "Switched — the free model hit a rate limit."],
    ["cost:escalate_free_weak", "Switched — the free model's answer needed a stronger model."],
    ["cost:escalate_free_error", "Switched — the free model failed."],
    ["cost:escalate_local_to_free", "Switched to a free cloud model — local attempts didn't complete."],
    ["cost:privacy_local", "Ran locally — private chat or sensitive content."],
    ["cost:free_disabled", "Free cloud models are turned off."],
    ["cost:strongest_local", "Ran locally — the strongest model available right now."],
    ["cost:strongest_free", "Used a free cloud model — the strongest model available right now."],
  ])("words %s as the router does", (code, text) => {
    expect(routeWhy(code)).toBe(text);
  });

  it.each([
    ["stage2:context", "Used the cloud because this chat is too long for this computer."],
    ["stage3:cold_load", "Started the local model for this chat."],
    ["local:busy_code", "Used the cloud because a project chat is using the local model."],
    ["local:none_installed", "Used the cloud because no local model is installed."],
    ["local:turned_off", "Used the cloud because Local AI is turned off."],
    ["local:start_failed", "Used the cloud because the local model couldn't start."],
    ["handoff:stall", "Switched because the first model stopped responding."],
  ])("names the cause for %s", (code, text) => {
    expect(routeWhy(code)).toBe(text);
  });

  it.each([
    ["sticky:switch:task_class", "Switched because this ask needs a different kind of model."],
    ["sticky:switch:failure", "Switched because the previous model failed or timed out."],
    ["sticky:switch:context", "Switched because this chat outgrew the previous model."],
    ["sticky:switch:hardware", "Switched because this computer is busy, gaming, or low on memory."],
    ["sticky:switch:user_pick", "Switched because you picked a model or retried on Frontier."],
    ["sticky:switch:unavailable", "Switched because the previous model is unavailable."],
    ["sticky:switch:leave_reasoner", "Switched back to the everyday chat model."],
    ["sticky:switch:task_start", "Picked a model for this conversation or task."],
    [
      "sticky:switch:vision",
      "Switched because this ask has a picture the previous model can't read.",
    ],
    [
      "sticky:switch:complex",
      "Switched because this ask needs a stronger model for multi-step work.",
    ],
    [
      "sticky:switch:coding",
      "Switched to a coding model because this ask is a coding task.",
    ],
  ])("shows sticky switch reason %s on the model line", (code, text) => {
    expect(routeWhy(code)).toBe(text);
    expect(ROUTE_WHY[code]).toBe(text);
  });

  // SwapTrigger (card 2) → sticky:switch:* mapping shares the same plain English.
  it.each([
    ["residency:swap:task_class", "sticky:switch:task_class"],
    ["residency:swap:failure", "sticky:switch:failure"],
    ["residency:swap:context", "sticky:switch:context"],
    ["residency:swap:hardware", "sticky:switch:hardware"],
    ["residency:swap:user_pick", "sticky:switch:user_pick"],
    ["residency:swap:vision", "sticky:switch:vision"],
    ["residency:swap:complex", "sticky:switch:complex"],
    ["residency:swap:coding", "sticky:switch:coding"],
  ] as const)("maps SwapTrigger %s through sticky %s", (trigger, sticky) => {
    expect(routeWhy(trigger)).toBe(ROUTE_WHY[sticky]);
    expect(routeWhy(trigger)).toBe(routeWhy(sticky));
    expect(routeWhy(trigger)).not.toMatch(/VRAM|quant|GPU/i);
  });

  it("falls back for an unknown code", () => {
    expect(routeWhy("not:a:real:code")).toBe(ROUTE_WHY_FALLBACK);
    expect(routeWhy(undefined, "already warm on this computer")).toBe(
      "already warm on this computer",
    );
  });

  it("tells an estimate only when there is one", () => {
    expect(savedLine(2400)).toBe("Estimated 2,400 frontier tokens saved");
    expect(savedLine(0)).toBeNull();
    expect(savedLine(undefined)).toBeNull();
  });

  it("labels local, free and cloud pills and keeps a bare name", () => {
    expect(pillLabel("local", "Gemma 4 E2B")).toBe("Local · Gemma 4 E2B");
    expect(pillLabel("free", "GLM 5.3")).toBe("Free · GLM 5.3");
    expect(pillLabel("cloud", "Grok 4.7")).toBe("Cloud · Grok 4.7");
    expect(pillLabel(undefined, "Grok 4.7")).toBe("Grok 4.7");
    expect(pillLabel("local", "Planned: Free Cloud · Executed: Local")).toBe(
      "Planned: Free Cloud · Executed: Local",
    );
  });

  it("uses honest trigger-specific copy for stage4 escalations and prefers dynamic detail", () => {
    for (const code of [
      "stage4:repeat_loop",
      "stage4:tool_errors",
      "stage4:edit_misses",
      "stage4:check_failures",
      "stage4:contended",
      "stage4:no_capable_local",
      "stage4:two_strikes",
    ]) {
      expect(ROUTE_WHY[code]).toBeTruthy();
      expect(routeWhy(code)).not.toContain("missed twice in a row");
      expect(routeWhy(code)).not.toMatch(/VRAM|quant|GPU/i);
    }
    const detail = "Moved to cloud after Qwen3 Coder 30B got stuck in a repeated blocked tool loop.";
    expect(routeWhy("stage4:repeat_loop", detail)).toBe(detail);
    expect(routeWhy("auto:gaming_online", "Moved to cloud because a game is running while Qwen3 Coder 30B was selected.")).toBe(
      "Moved to cloud because a game is running while Qwen3 Coder 30B was selected.",
    );
  });

  it("enables the cloud unsigned note only for local:cloud_wanted_unsigned", () => {
    expect(routeWhy("local:cloud_wanted_unsigned")).toBe(ROUTE_WHY["local:no_keys"]);
    expect(showCloudUnsignedNote("local:cloud_wanted_unsigned")).toBe(true);
    for (const code of [
      undefined,
      "local:no_keys",
      "local:default",
      "route:light_chat_local",
      "cost:local_warm",
      "privacy:local_only",
      "adult:local_only",
      "mode:always_local",
      "stage0:local_only",
      "local:cloud_down",
    ]) {
      expect(showCloudUnsignedNote(code)).toBe(false);
    }
  });
});
