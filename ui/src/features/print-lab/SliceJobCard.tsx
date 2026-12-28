import { duration } from "./duration";
import type { SliceJob } from "./sliceApi";

function grams(value: number | null): string {
  return value === null ? "Unknown" : `${value.toFixed(1)} g`;
}

/** Progress with Stop, then what the slicer expects the print to take. */
export function SliceJobCard({ job, stopping, onStop }: {
  job: SliceJob;
  stopping: boolean;
  onStop: (id: number) => void;
}) {
  if (job.state === "failed") return <p role="alert">Couldn't slice {job.model}: {job.error}</p>;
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
      <p role="status">Saved {job.saved}. The original {job.model} is unchanged.</p>
      <p>Print time: {job.predictionS === null ? "unknown" : duration(job.predictionS)}</p>
      <div className="gcode-table-wrap">
        <table className="gcode-table">
          <caption>Filament</caption>
          <thead><tr><th scope="col">Filament</th><th scope="col">Weight</th></tr></thead>
          <tbody>
            {job.filaments.map((f) => (
              <tr key={f.number}>
                <th scope="row">
                  {f.color && <span className="gcode-swatch" style={{ background: f.color }} />}
                  {f.number}. {f.name ?? f.material ?? "Unknown"}
                </th>
                <td>{grams(f.grams)}</td>
              </tr>
            ))}
            {job.filaments.length > 1 && <tr><th scope="row">Total</th><td>{grams(job.totalGrams)}</td></tr>}
          </tbody>
        </table>
      </div>
      <p>
        {job.calibration
          ? "Calibration: on. The printer levels and calibrates before this print."
          : "Calibration: off, for TPU or a measured pressure advance."}
      </p>
    </section>
  );
}
