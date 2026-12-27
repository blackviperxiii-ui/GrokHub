import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { printLabBlenderPreviews } from "./api";
import {
  parseHeadlessPreviews,
  previewKindLabel,
  type HeadlessPreviewState,
} from "./previewShots";

/** An answer and the request it is for. */
type Loaded = { request: string; state: HeadlessPreviewState | { kind: "failed"; text: string } };

export function HeadlessPreviews({ model, reloadKey = 0 }: { model?: string; reloadKey?: number }) {
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const [reloadTick, setReloadTick] = useState(0);

  const refresh = () => setReloadTick((tick) => tick + 1);

  const request = `${reloadKey}/${reloadTick}/${model ?? ""}`;
  // An answer to an earlier request is not shown.
  const state = loaded?.request === request ? loaded.state : null;

  useEffect(() => {
    let live = true;
    printLabBlenderPreviews(model).then(
      (raw) => {
        if (live) setLoaded({ request, state: parseHeadlessPreviews(raw) });
      },
      (err) => {
        if (live) {
          const detail = errorText(err);
          setLoaded({
            request,
            state: {
              kind: "failed",
              text: detail ? `Couldn't load headless previews: ${detail}` : "Couldn't load headless previews.",
            },
          });
        }
      },
    );
    return () => {
      live = false;
    };
  }, [model, request]);

  return (
    <section className="print-lab-previews" aria-label="Headless previews">
      <div className="print-lab-previews-head">
        <h3>Headless previews</h3>
        <button
          type="button"
          onClick={refresh}
          disabled={state === null}
        >
          Refresh
        </button>
      </div>
      {state === null ? (
        <p>Loading headless previews…</p>
      ) : state.kind === "failed" ? (
        <ErrorCard
          message={state.text}
          label="Headless previews error"
          onRetry={refresh}
          retryLabel="Retry"
        />
      ) : state.kind === "missing" ? (
        <p>{state.note}</p>
      ) : (
        <ul className="print-lab-preview-grid">
          {state.shots.map((shot) => (
            <li key={`${shot.kind}-${shot.name}`}>
              <figure>
                <img
                  alt={`${previewKindLabel(shot.kind)} preview ${shot.name}`}
                  src={`data:${shot.mime};base64,${shot.bytesBase64}`}
                />
                <figcaption>
                  {previewKindLabel(shot.kind)} · {shot.name}
                </figcaption>
              </figure>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
