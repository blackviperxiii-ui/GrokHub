import type { RoutineRow } from "../../routinesApi";
import "./RemoteJobs.css";

export const REMOTE_JOBS_TITLE = "On your other devices";

function summary(row: RoutineRow): string {
  const parts = [row.remoteKind === "automation" ? "Automation" : "Routine", ...row.triggers];
  if (row.remoteKind === "routine" && row.steps > 0) parts.push(row.steps === 1 ? "1 step" : `${row.steps} steps`);
  if (!row.on) parts.push("Off");
  return parts.join(" · ");
}

/** Read-only copies of routines and automations that run on paired computers. */
export function RemoteJobs({ rows }: { rows: RoutineRow[] }) {
  if (rows.length === 0) return null;
  return (
    <section className="remote-jobs" aria-label={REMOTE_JOBS_TITLE}>
      <div className="wb-section-head">
        <h3>{REMOTE_JOBS_TITLE}</h3>
        <span className="wb-section-meta">{rows.length}</span>
      </div>
      <p className="note">These run on the device that owns them. Change or run them there.</p>
      <ul className="rows">
        {rows.map((row) => (
          <li key={row.remoteId ?? row.name} className="card automation routine" aria-label={row.name}>
            <div className="fleet-card-head">
              <div className="card-title">{row.name}</div>
            </div>
            {row.about && <div className="card-status remote-jobs-about">{row.about}</div>}
            <div className="card-status">{summary(row)}</div>
            <div className="card-status">{`Runs on ${row.ownerDeviceName || "another device"}`}</div>
          </li>
        ))}
      </ul>
    </section>
  );
}
