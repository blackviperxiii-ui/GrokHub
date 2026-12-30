import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { errorText } from "../../errorText";
import {
  printLabAddPrinter,
  printLabDiscoverPrinters,
  type DiscoveredPrinter,
  type FleetView,
} from "./api";

export type DiscoverState =
  | { kind: "idle" }
  | { kind: "scanning" }
  | { kind: "failed"; text: string }
  | { kind: "ready"; items: DiscoveredPrinter[] };

export interface DiscoverAddError {
  lead: DiscoveredPrinter;
  text: string;
}

export function discoveredPrinterName(lead: DiscoveredPrinter): string {
  return lead.model?.trim() || lead.name.trim();
}

export function looksLikeIp(value: string): boolean {
  const trimmed = value.trim();
  if (/^(?:\d{1,3}\.){3}\d{1,3}$/.test(trimmed)) return true;
  return trimmed.includes(":") && /^[0-9a-fA-F:]+$/.test(trimmed);
}

/** Plain-language label for a discovered printer without exposing its address or protocol. */
export function discoveredPrinterLabel(lead: DiscoveredPrinter): { title: string; detail: string } {
  const model = lead.model?.trim() ?? "";
  const rawName = lead.name.trim();
  const safeName = rawName && !looksLikeIp(rawName) ? rawName : "";
  if (model) {
    return {
      title: model,
      detail:
        safeName && safeName.toLowerCase() !== model.toLowerCase()
          ? `${safeName} · on your network`
          : "On your network",
    };
  }
  return {
    title: safeName || "Network printer",
    detail: "On your network",
  };
}

export function usePrinterDiscovery({
  onAdded,
  keepResultsOnAddError = false,
}: {
  onAdded: (next: FleetView, savedName: string, lead: DiscoveredPrinter) => void;
  keepResultsOnAddError?: boolean;
}) {
  const [discover, setDiscover] = useState<DiscoverState>({ kind: "idle" });
  const [addingIp, setAddingIp] = useState<string | null>(null);
  const [addError, setAddError] = useState<DiscoverAddError | null>(null);

  const scanSeq = useRef(0);
  const mounted = useRef(true);
  const addingRef = useRef(false);
  const onAddedRef = useRef(onAdded);

  useLayoutEffect(() => {
    onAddedRef.current = onAdded;
  });

  useEffect(() => {
    mounted.current = true;
    const seqRef = scanSeq;
    return () => {
      mounted.current = false;
      seqRef.current += 1;
      // Hiding in an <Activity> runs cleanup while keeping state; clear an aborted scan so returning isn't stuck on "Scanning…".
      setDiscover((prev) => (prev.kind === "scanning" ? { kind: "idle" } : prev));
    };
  }, []);

  const findPrinters = useCallback(async () => {
    const seq = ++scanSeq.current;
    setAddError(null);
    setDiscover({ kind: "scanning" });
    try {
      const items = await printLabDiscoverPrinters();
      if (!mounted.current || scanSeq.current !== seq) return;
      setDiscover({ kind: "ready", items });
    } catch (err) {
      if (!mounted.current || scanSeq.current !== seq) return;
      setDiscover({ kind: "failed", text: errorText(err) });
    }
  }, []);

  const addDiscovered = useCallback(
    async (lead: DiscoveredPrinter) => {
      if (addingRef.current) return;
      addingRef.current = true;
      setAddingIp(lead.ip);
      setAddError(null);
      try {
        const savedName = discoveredPrinterName(lead);
        const next = await printLabAddPrinter(savedName, lead.ip);
        if (!mounted.current) return;
        setDiscover((prev) =>
          prev.kind === "ready"
            ? {
                kind: "ready",
                items: prev.items.map((item) =>
                  item.ip === lead.ip ? { ...item, alreadySaved: true } : item,
                ),
              }
            : prev,
        );
        onAddedRef.current(next, savedName, lead);
      } catch (err) {
        if (!mounted.current) return;
        const text = errorText(err);
        if (keepResultsOnAddError) {
          setAddError({ lead, text });
        } else {
          setDiscover({ kind: "failed", text });
        }
      } finally {
        addingRef.current = false;
        setAddingIp(null);
      }
    },
    [keepResultsOnAddError],
  );

  const reset = useCallback(() => {
    scanSeq.current += 1;
    setDiscover({ kind: "idle" });
    setAddError(null);
  }, []);

  return {
    discover,
    addingIp,
    addError,
    findPrinters,
    addDiscovered,
    reset,
  };
}
