import type { MemoryFixId, MemoryFixOffer } from "./memoryFixApi";
import "./memory-fix.css";

export function MemoryFix({
  offer,
  busy,
  onFix,
}: {
  offer: MemoryFixOffer;
  busy: boolean;
  onFix: (fix: MemoryFixId) => void;
}) {
  const chain = offer.chain ?? [];
  return (
    <div className="local-preferred-error memory-fix" role="group" aria-label="Out of memory fixes">
      <p className="note memory-fix-line">{offer.line}</p>
      <div className="memory-fix-actions">
        {offer.fixes.map(({ fix, label }) => (
          <button
            key={fix}
            type="button"
            className="quiet"
            disabled={busy}
            onClick={() => onFix(fix)}
          >
            {label}
          </button>
        ))}
      </div>
      {chain.length > 1 && (
        <p className="note memory-fix-line">Tries in order: {chain.join(" → ")}</p>
      )}
    </div>
  );
}
