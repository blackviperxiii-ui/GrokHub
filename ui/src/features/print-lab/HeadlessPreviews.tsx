import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { ErrorCard } from "../page-boundary/ErrorCard";
import { printLabBlenderPreviews } from "./api";
import {
  parseHeadlessPreviews,
  previewKindLabel,
  type HeadlessPreviewState,
} from "./previewShots";

export function HeadlessPreviews({ model, reloadKey = 0 }: { model?: string; reloadKey?: number }) {
  const [state, setState] = useState<HeadlessPreviewState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reloadTick, setReloadTick] = useState(0);

  const refresh = () => setReloadTick((tick) => tick + 1);

  useEffect(() => {
    let live = true;
    setState(null);
    setError(null);
    printLabBlenderPreviews(model).then(
      (raw) => {
        if (live) setState(parseHeadlessPreviews(raw));
      },
      (err) => {
        if (live) {
          const detail = errorText(err);
          setError(
            detail
              ? `Couldn't load headless previews: ${detail}`
              : "Couldn't load headless previews.",
          );
        }
      },
    );
    return () => {
      live = false;
    };
  }, [model, reloadTick, reloadKey]);

  return (
    <section className="print-lab-previews" aria-label="Headless previews">
      <div className="print-lab-previews-head">
        <h3>Headless previews</h3>
        <button
          type="button"
          onClick={refresh}
          disabled={state === null && error === null}
        >
          Refresh
        </button>
      </div>
      {error !== null ? (
        <ErrorCard
          message={error}
          label="Headless previews error"
          onRetry={refresh}
          retryLabel="Retry"
        />
      ) : state === null ? (
        <p>Loading headless previews…</p>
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
