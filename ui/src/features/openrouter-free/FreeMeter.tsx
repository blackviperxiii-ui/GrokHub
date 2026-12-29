import type { FreeRequests } from "./api";
import { clockTime } from "./time";
import "./openrouter-free.css";

/** Settings: how today's free requests stand. Nothing here can be changed. */
export function FreeMeter({ today }: { today: FreeRequests }) {
  const { used, limit, reserve } = today;
  const full = Math.max(limit, 1);
  const atReserve = used < limit && limit - used <= reserve;
  return (
    <div className="free-meter">
      <p>
        Free requests today: <strong>{`${used} / ${limit}`}</strong>
      </p>
      <meter aria-label="Free requests today" min={0} max={full} high={full - reserve} value={Math.min(used, full)}>
        {`${used} of ${limit}`}
      </meter>
      <p className="note free-meter-facts">
        <span>Starts over at {clockTime(today.resetAt)}</span>
        <span>Saved for your own messages: {reserve}</span>
        <span>{`This minute: ${today.minuteUsed} of ${today.perMinute}`}</span>
      </p>
      {atReserve && <p className="note">Only your own messages use the rest of today. Background work waits.</p>}
      {!today.known && <p className="note">OpenRouter hasn't confirmed today's count yet.</p>}
    </div>
  );
}
