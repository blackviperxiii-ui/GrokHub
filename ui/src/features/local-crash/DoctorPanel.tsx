import type { DoctorSummary } from "./types";
import "./local-crash.css";

export function DoctorPanel({ doctor }: { doctor: DoctorSummary }) {
  const d = doctor.details;
  const degraded = doctor.verdict === "degraded" || d.cpuOnGpuPlan;
  const variantText =
    d.installedVariant || d.selectedVariant
      ? `${d.installedVariant ?? "none"} installed / ${d.selectedVariant ?? "unknown"} selected`
      : "unknown";
  const pinText =
    d.installedPin || d.pinnedVersion
      ? `${d.installedPin ?? "unknown"} (pinned ${d.pinnedVersion ?? "unknown"})`
      : "unknown";
  const vulkanText = d.vulkanLoader
    ? d.vulkanIcds.length > 0
      ? `Loader OK · ${d.vulkanIcds.join(", ")}`
      : d.vulkanMissingHint
        ? `Loader OK · missing ICD (install ${d.vulkanMissingHint})`
        : "Loader OK"
    : d.vulkanMissingHint
      ? `Missing loader (${d.vulkanMissingHint})`
      : "Loader missing";

  return (
    <details className="local-doctor-panel" open={degraded || Boolean(d.vulkanMissingHint)}>
      <summary className="local-doctor-summary">
        <span>Local Doctor</span>
        {degraded && <span className="badge warn">Degraded</span>}
        <span className="note">{doctor.summary}</span>
      </summary>
      <dl className="local-doctor-grid">
        <dt>Variant</dt>
        <dd>{variantText}</dd>
        <dt>Pin</dt>
        <dd>{pinText}</dd>
        {d.gpuName && (
          <>
            <dt>GPU</dt>
            <dd>{d.driver ? `${d.gpuName} (driver ${d.driver})` : d.gpuName}</dd>
          </>
        )}
        <dt>Vulkan</dt>
        <dd>{vulkanText}</dd>
        {(d.hipPath || d.gfxArch || d.rocmReady !== null) && (
          <>
            <dt>HIP / ROCm</dt>
            <dd>
              {[
                d.hipPath ?? "not found",
                d.gfxArch ? `arch ${d.gfxArch}` : null,
                d.rocmReady === true
                  ? "Tensile ready"
                  : d.rocmReady === false
                    ? "fallback to Vulkan"
                    : null,
              ]
                .filter(Boolean)
                .join(" · ")}
            </dd>
          </>
        )}
        {d.hugePages && (
          <>
            <dt>Huge pages</dt>
            <dd>{d.hugePages}</dd>
          </>
        )}
        {d.cpuOnGpuPlan && (
          <>
            <dt>Status</dt>
            <dd>
              CPU loaded on a {d.plannedBackend ?? "GPU"} plan (not ready for GPU acceleration)
            </dd>
          </>
        )}
      </dl>
    </details>
  );
}
