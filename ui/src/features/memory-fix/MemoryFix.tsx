import type { MemoryFixId, MemoryFixOffer } from "./memoryFixApi";

export function MemoryFix({
  offer,
  busy,
  onFix,
}: {
  offer: MemoryFixOffer;
  busy: boolean;
  onFix: (fix: MemoryFixId) => void;
}) {
  return (
    <div className="local-preferred-error" role="group" aria-label="Out of memory fixes">
      <p className="note">{offer.line}</p>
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
  );
}
