import { duration } from "./duration";
import type { SliceJob } from "./sliceApi";
import { SlicerErrorDetails } from "./StudioFlow";

function grams(value: number | null): string {
  return value === null ? "Unknown" : `${value.toFixed(1)} g`;
}

function metres(value: number | null): string {
  return value === null ? "Unknown" : `${value.toFixed(2)} m`;
}

/** Adds up lengths; null when one is unknown. */
function sum(values: (number | null)[]): number | null {
  return values.reduce<number | null>((all, v) => (all === null || v === null ? null : all + v), 0);
}

/** Progress with Stop, then what the slicer expects the print to take. */
export function SliceJobCard({ job, stopping, onStop }: {
  job: SliceJob;
  stopping: boolean;
  onStop: (id: number) => void;
}) {
  if (job.state === "failed") {
    return (
      <div className="slice-job-failed">
        <p role="alert">Couldn&apos;t slice {job.model}: {job.error}</p>
        {job.details && <SlicerErrorDetails details={job.details} />}
      </div>
    );
  }
  if (job.state === "stopped") return <p role="status">Stopped slicing {job.model}. Nothing was saved.</p>;
  if (job.state === "running") {
    return (
      <section className="slice-job" aria-label="Slicing">
        <p role="status">
          Slicing {job.model}: {job.message}{job.percent === null ? "…" : ` (${job.percent}%)`}
        </p>
        <progress aria-label="Slicing progress" max={100} {...(job.percent === null ? {} : { value: job.percent })} />
        <div className="slice-row">
          <button type="button" disabled={stopping} onClick={() => onStop(job.id)}>
            {stopping ? "Stopping…" : "Stop"}
          </button>
        </div>
      </section>
    );
  }
  return (
    <section className="slice-job" aria-label="Slice estimate">
      <p role="status">Saved {job.saved} with {job.slicer}. The original {job.model} is unchanged.</p>
      {job.repairNote && <p className="slice-note">{job.repairNote}</p>}
      <p>Print time: {job.predictionS === null ? "unknown" : duration(job.predictionS)}</p>
      {job.layers.length === 1 && <p>Layers: {job.layers[0]}</p>}
      {job.layers.length > 1 && <p>Layers on each plate: {job.layers.join(", ")}</p>}
      {job.cost !== null && <p>Filament cost: {job.cost.toFixed(2)}, at the presets&apos; price per kilogram</p>}
      <div className="gcode-table-wrap">
        <table className="gcode-table">
          <caption>Filament</caption>
          <thead><tr><th scope="col">Filament</th><th scope="col">Weight</th><th scope="col">Length</th></tr></thead>
          <tbody>
            {job.filaments.map((f) => (
              <tr key={f.number}>
                <th scope="row">
                  {f.color && <span className="gcode-swatch" style={{ background: f.color }} />}
                  {f.number}. {f.name ?? f.material ?? "Unknown"}{f.slot ? ` · ${f.slot}` : ""}
                </th>
                <td>{grams(f.grams)}</td>
                <td>{metres(f.lengthM)}</td>
              </tr>
            ))}
            {job.filaments.length > 1 && (
              <tr>
                <th scope="row">Total</th>
                <td>{grams(job.totalGrams)}</td>
                <td>{metres(sum(job.filaments.map((f) => f.lengthM)))}</td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <p>
        {job.calibration
          ? "Calibration: on. The start checks will confirm whether this printer supports it."
          : "Calibration: off, for soft filament, a measured pressure advance, or because you turned it off."}
      </p>
      <p className="slice-note slice-path">G-code file: {job.path}</p>
    </section>
  );
}
