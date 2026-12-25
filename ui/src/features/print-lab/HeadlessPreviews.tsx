import { useEffect, useState } from "react";
import { printLabBlenderPreviews } from "./api";
import {
  parseHeadlessPreviews,
  previewKindLabel,
  PREVIEW_MISSING_NOTE,
  type HeadlessPreviewState,
} from "./headlessPreviews";

export function HeadlessPreviews({ model }: { model?: string }) {
  const [state, setState] = useState<HeadlessPreviewState | null>(null);

  useEffect(() => {
    let live = true;
    printLabBlenderPreviews(model).then(
      (raw) => {
        if (live) setState(parseHeadlessPreviews(raw));
      },
      () => {
        if (live) setState({ kind: "missing", note: PREVIEW_MISSING_NOTE });
      },
    );
    return () => {
      live = false;
    };
  }, [model]);

  return (
    <section className="print-lab-previews" aria-label="Headless previews">
      <h3>Headless previews</h3>
      {state === null ? (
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
