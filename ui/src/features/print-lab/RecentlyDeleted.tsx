import { useEffect, useId, useRef, useState } from "react";
import { errorText } from "../../errorText";
import { printLabTrash, type TrashedModel } from "./api";
import { baseName, fileSize } from "./modelText";
import "./RecentlyDeleted.css";

interface Props {
  busy: boolean;
  /** Changes when the library may have changed, so the list is read again. */
  revision: number;
  onRestore: (item: TrashedModel) => Promise<void>;
  onPurge: (item: TrashedModel) => Promise<void>;
}

/** Deleted models that can still come back. Hidden while there are none. */
export function RecentlyDeleted({ busy, revision, onRestore, onPurge }: Props) {
  const [items, setItems] = useState<TrashedModel[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [reads, setReads] = useState(0);
  const known = useRef<number | null>(null);
  const listId = useId();

  useEffect(() => {
    let live = true;
    printLabTrash().then(
      (found) => {
        if (!live) return;
        // Open the section when a model lands in it, so it is easy to get back.
        if (known.current !== null && found.length > known.current) setOpen(true);
        known.current = found.length;
        setItems(found);
        setError(null);
      },
      (err) => {
        if (live) setError(errorText(err));
      },
    );
    return () => {
      live = false;
    };
  }, [revision, reads]);

  // Read the list again after a failure too: the model may already be gone.
  async function run(action: Props["onRestore"], item: TrashedModel) {
    await action(item);
    setConfirming(null);
    setReads((n) => n + 1);
  }

  if (error === null && items.length === 0) return null;

  return (
    <section className="print-lab-trash" aria-label="Recently deleted">
      {error !== null && <p role="alert">{error}</p>}
      {items.length > 0 && (
        <button
          type="button"
          aria-expanded={open}
          aria-controls={listId}
          onClick={() => setOpen(!open)}
        >
          <span aria-hidden="true">{open ? "▾" : "▸"}</span> Recently deleted ({items.length})
        </button>
      )}
      <ul id={listId} hidden={!open}>
        {items.map((item) => {
          const when = new Date(item.deletedAt);
          return (
            <li key={item.id}>
              <span className="print-lab-library-info">
                <strong title={item.name}>{baseName(item.name)}</strong>
                {item.name.startsWith("splits/") && <span>Split part of {item.name.split("/")[1]}</span>}
                <span>
                  {item.format.toUpperCase()} · {fileSize(item.size)} · Deleted{" "}
                  <time dateTime={when.toISOString()}>{when.toLocaleString()}</time>
                </span>
              </span>
              {confirming === item.id ? (
                <div role="group" aria-label={`Confirm deleting ${item.name} forever`}>
                  <span>
                    Delete <strong>{item.name}</strong> forever? This can’t be undone.
                  </span>
                  <button type="button" disabled={busy} onClick={() => void run(onPurge, item)}>
                    Confirm delete forever
                  </button>
                  <button type="button" autoFocus disabled={busy} onClick={() => setConfirming(null)}>
                    Cancel
                  </button>
                </div>
              ) : (
                <div>
                  <button
                    type="button"
                    disabled={busy}
                    aria-label={`Restore ${item.name}`}
                    onClick={() => void run(onRestore, item)}
                  >
                    Restore
                  </button>
                  <button
                    type="button"
                    disabled={busy}
                    aria-label={`Delete ${item.name} forever`}
                    onClick={() => setConfirming(item.id)}
                  >
                    Delete forever
                  </button>
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
