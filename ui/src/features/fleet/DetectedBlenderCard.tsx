import { useEffect, useState } from "react";
import { fetchBlenderStatus } from "./blenderTools";
import {
  blenderStatusLine,
  cleaveStatusLine,
  type DetectedBlender,
} from "./detectedTools";

export function DetectedBlenderCard({ refreshKey = 0 }: { refreshKey?: number }) {
  const [status, setStatus] = useState<DetectedBlender | null>(null);

  useEffect(() => {
    let live = true;
    fetchBlenderStatus().then((next) => {
      if (live) setStatus(next);
    });
    return () => {
      live = false;
    };
  }, [refreshKey]);

  return (
    <section className="fleet-section" aria-labelledby="fleet-tools-head">
      <div className="fleet-section-head">
        <h2 id="fleet-tools-head">Detected tools</h2>
      </div>
      <div className="fleet-tools">
        <article className="card device" aria-label="Blender">
          <div className="card-title">Blender</div>
          {status === null ? (
            <div className="card-status">Checking for Blender…</div>
          ) : (
            <>
              <div className="card-status">{blenderStatusLine(status)}</div>
              <p>{cleaveStatusLine(status)}</p>
            </>
          )}
        </article>
      </div>
    </section>
  );
}
