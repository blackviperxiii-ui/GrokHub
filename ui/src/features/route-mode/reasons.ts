/** Plain-English tooltip for every route reason code, plus a safe fallback. */
export const ROUTE_WHY: Record<string, string> = {
  "size:warm_local": "Ran on this computer because the local model was already ready.",
  "route:light_chat_local": "Ran on this computer because this was a light chat.",
  "local:cloud_benched": "Ran on this computer because cloud models are paused.",
  "privacy:local_only": "Kept on this computer to protect sensitive content.",
  "adult:local_only": "Kept on this computer because this chat stays private.",
  "adult:voice_local": "Voice stays on this computer for this chat.",
  "offline:local": "Ran on this computer because you are offline.",
  "local:no_keys": "Ran on this computer because no cloud sign-in is set up.",
  "local:cloud_wanted_unsigned": "Ran on this computer because no cloud sign-in is set up.",
  "voice:local_only": "Voice replies are set to stay on this computer.",
  "code:local_only": "This project chat is set to local models only.",
  "local:coding_first": "Tried the local coding model first.",
  "local:cloud_down": "Ran on this computer because cloud models were unavailable.",
  "handoff:limit": "Moved here because the cloud model hit its rate limit.",
  "handoff:credit": "Moved here because the cloud account is out of credit.",
  "handoff:auth": "Moved here because the cloud sign-in was refused.",
  "handoff:free_cap": "Moved here because the cloud free tier hit its limit.",
  "handoff:refused": "Moved here because the online model declined this task.",
  "handoff:stall": "Switched because the first model stopped responding.",
  "handoff:dropped": "Switched because the first model's connection dropped.",
  "handoff:outage": "Switched because the first model had a server error.",
  "handoff:offline": "Switched because the first model couldn't be reached.",
  "handoff:error": "Switched because the first model failed.",
  "auto:contended_online": "Switched to cloud because this computer is busy with something else.",
  "local:escalate_verify": "Escalated to cloud after the local reply did not check out.",
  "local:escalate_hard": "Escalated to cloud because this ask needed a stronger model.",
  "route:light_chat_online": "Used the cloud for this chat.",
  "route:code_online": "Used the cloud for this coding ask.",
  "chat:online_first": "Used the cloud first for this chat.",
  "mode:always_local": "Always Local is on, so this stayed on this computer.",
  "mode:prefer_cloud": "Prefer Cloud is on, so this used a cloud model.",
  "mode:retry_frontier": "Retried on a cloud model.",
  "mode:keep_local": "Kept on this computer because you asked.",
  "stage0:local_only": "Kept on this computer because this chat stays on this device.",
  "stage0:retry_frontier": "Retried on a cloud model.",
  "stage0:prefer_cloud": "Prefer Cloud is on, so this used a cloud model.",
  "stage1:contended": "Switched to cloud because this computer is busy with something else.",
  "stage2:online_kind": "Used the cloud because this ask needed a stronger model.",
  "stage2:context": "Used the cloud because this chat is too long for this computer.",
  "stage2:prefill": "Used the cloud because reading this ask here would take too long.",
  "stage2:images": "Used the cloud because this ask has pictures this computer should not take.",
  "stage2:difficulty": "Used the cloud because this ask is harder than this computer's usual work.",
  "stage3:loop_lock": "Stayed with the model that already started this turn.",
  "stage3:cold_load": "Started the local model for this chat.",
  "local:fleet_gpu": "Ran on another computer of yours.",
  "local:reuse_loaded": "Ran on this computer because the local model was already ready.",
  "local:turned_off": "Used the cloud because Local AI is turned off.",
  "local:none_installed": "Used the cloud because no local model is installed.",
  "local:start_failed": "Used the cloud because the local model couldn't start.",
  "local:busy_code": "Used the cloud because a project chat is using the local model.",
  "local:too_big": "Used the cloud because the local model needs more memory than this computer has.",
  "local:resting": "Used the cloud because the local model is paused to free up this computer.",
  "local:step_up": "Used the cloud because the last try needed a stronger model.",
  "local:loaded_mismatch_online": "Used the cloud because the loaded local model isn't a coding model.",
  "local:no_vision": "Used the cloud because the local model can't read pictures.",
  "code:connector_online": "Used the cloud because the local model can't use the connected app this needs.",
  "auto:gaming_online": "Used the cloud because a game is running.",
  "words:model": "Used the model you asked for.",
  "openrouter:pick": "Used the OpenRouter model you picked.",
  "agent:tier": "Used the model tier set for this agent.",
  "route:research_online": "Used the cloud because this ask needs the web.",
  "openrouter:free_chain": "Used a free cloud model.",
  "stage3:cold": "Used the cloud because no local model was ready.",
  "stage3:fits": "Ran on this computer because the local model was ready and up to it.",
  "stage4:repeat_loop": "Moved to cloud after the local model got stuck in a repeated blocked tool loop.",
  "stage4:tool_errors": "Moved to cloud after the local model hit repeated tool errors.",
  "stage4:edit_misses": "Moved to cloud after the local model could not apply file edits cleanly.",
  "stage4:check_failures": "Moved to cloud after the local model hit the same failing check repeatedly.",
  "stage4:contended": "Moved to cloud because this computer is busy with a game or heavy workload.",
  "stage4:no_capable_local": "Moved to cloud because no capable local coding model is installed.",
  "stage4:two_strikes": "Moved to cloud after the local model hit repeated tool errors.",
  "cost:local_warm": "Ran locally — this computer could handle it.",
  "cost:free_local_cold": "Used a free cloud model — local model wasn't loaded.",
  "cost:free_local_limit": "Used a free cloud model — task exceeded the local limit.",
  "cost:free_local_busy": "Used a free cloud model — this computer was busy.",
  "cost:frontier_hard": "Used frontier — this task needs a stronger model.",
  "cost:frontier_free_quota": "Used frontier — free requests are used up or saved for larger tasks.",
  "cost:escalate_free_rate_limit": "Switched — the free model hit a rate limit.",
  "cost:escalate_free_weak": "Switched — the free model's answer needed a stronger model.",
  "cost:escalate_free_error": "Switched — the free model failed.",
  "cost:escalate_local_to_free": "Switched to a free cloud model — local attempts didn't complete.",
  "cost:privacy_local": "Ran locally — private chat or sensitive content.",
  "cost:free_disabled": "Free cloud models are turned off.",
  "cost:strongest_local": "Ran locally — the strongest model available right now.",
  "cost:strongest_free": "Used a free cloud model — the strongest model available right now.",
  "local:default": "Ran on this computer.",
  "cloud:default": "Ran on a cloud model.",
  "auto:work_order_plan_execute":
    "Planned once, then ran file edits and checks on this computer.",
  "auto:work_order_rescue":
    "Local edits failed twice; the planner revised the WorkOrder and tried again on this computer.",
  "auto:plan_execute": "Planned once, then ran steps on this computer.",
  "auto:plan_execute_escalate": "Local steps failed twice; escalated with the full error context.",
  "sticky:switch:task_class": "Switched because this ask needs a different kind of model.",
  "sticky:switch:failure": "Switched because the previous model failed or timed out.",
  "sticky:switch:context": "Switched because this chat outgrew the previous model.",
  "sticky:switch:hardware": "Switched because this computer is busy, gaming, or low on memory.",
  "sticky:switch:user_pick": "Switched because you picked a model or retried on Frontier.",
  "sticky:switch:unavailable": "Switched because the previous model is unavailable.",
  "sticky:switch:leave_reasoner": "Switched back to the everyday chat model.",
  "sticky:switch:task_start": "Picked a model for this conversation or task.",
  "sticky:switch:vision":
    "Switched because this ask has a picture the previous model can't read.",
  "sticky:switch:complex":
    "Switched because this ask needs a stronger model for multi-step work.",
  "sticky:switch:coding":
    "Switched to a coding model because this ask is a coding task.",
  // SwapTrigger codes from the residency lock (card 2) → same route-why text.
  "residency:swap:task_class": "Switched because this ask needs a different kind of model.",
  "residency:swap:failure": "Switched because the previous model failed or timed out.",
  "residency:swap:context": "Switched because this chat outgrew the previous model.",
  "residency:swap:hardware": "Switched because this computer is busy, gaming, or low on memory.",
  "residency:swap:user_pick": "Switched because you picked a model or retried on Frontier.",
  "residency:swap:vision":
    "Switched because this ask has a picture the previous model can't read.",
  "residency:swap:complex":
    "Switched because this ask needs a stronger model for multi-step work.",
  "residency:swap:coding":
    "Switched to a coding model because this ask is a coding task.",
};

export const ROUTE_WHY_FALLBACK = "This reply used the model named on the badge.";

export const ROUTE_REASON_CODES = Object.keys(ROUTE_WHY);

export function routeWhy(code: string | undefined, why?: string | null): string {
  const trimmed = why?.trim();
  if ((code?.startsWith("stage4:") || code === "auto:gaming_online") && trimmed) {
    return trimmed;
  }
  if (code && ROUTE_WHY[code]) return ROUTE_WHY[code];
  if (trimmed) return trimmed;
  return ROUTE_WHY_FALLBACK;
}

/** The quiet line under the reason when a turn left a paid model alone. */
export function savedLine(tokens: number | undefined): string | null {
  return tokens && tokens > 0 ? `Estimated ${tokens.toLocaleString("en-US")} frontier tokens saved` : null;
}

/** True only when a local turn wanted or tried cloud and had no cloud sign-in. */
export function showCloudUnsignedNote(reason: string | undefined): boolean {
  return reason === "local:cloud_wanted_unsigned";
}

export function pillLabel(place: string | undefined, model: string): string {
  const name = model.trim() || "model";
  // Hybrid planner/executor turns already carry the quiet dual-lane label.
  if (name.startsWith("Planned:")) return name;
  if (place === "cloud") return `Cloud · ${name}`;
  if (place === "free") return `Free · ${name}`;
  if (place === "local") return `Local · ${name}`;
  return name;
}
