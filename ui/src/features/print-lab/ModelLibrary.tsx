import { useEffect, useId, useMemo, useRef, useState } from "react";
import type { ModelFile } from "./api";
import { modelThumbnail } from "./thumbnail";
import "./ModelLibrary.css";

type Scope = "all" | "models" | "splits";
type Sort = "name" | "modified" | "size";

const COLLAPSED_KEY = "nyx.print-lab.library-collapsed";

function savedCollapsed(): boolean {
  try {
    return localStorage.getItem(COLLAPSED_KEY) === "true";
  } catch {
    return false;
  }
}

type Editing =
  | { kind: "none" }
  | { kind: "rename"; name: string; value: string }
  | { kind: "delete"; name: string };

interface Props {
  models: ModelFile[];
  picked: string;
  busy: boolean;
  dragging: boolean;
  revision: number;
  onPick: (name: string) => void;
  onRename: (name: string, newName: string) => Promise<boolean>;
  onDelete: (name: string) => Promise<boolean>;
  onRefresh: () => void;
}

function baseName(name: string): string {
  return name.slice(name.lastIndexOf("/") + 1);
}

function stem(name: string): string {
  const dot = name.lastIndexOf(".");
  return dot > 0 ? name.slice(0, dot) : name;
}

function fileSize(bytes: number | undefined): string {
  if (bytes === undefined) return "Size unknown";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function Thumbnail({ model, revision }: { model: ModelFile; revision: number }) {
  const ref = useRef<HTMLSpanElement>(null);
  const [image, setImage] = useState<{ key: string; src: string | null } | null>(null);
  const { name, format, size, modified } = model;
  const key = JSON.stringify([name, format, size, modified, revision]);

  useEffect(() => {
    let live = true;
    let started = false;
    const start = () => {
      if (started) return;
      started = true;
      void modelThumbnail({ name, format, size, modified }, () => !live).then((result) => {
        if (live) setImage({ key, src: result });
      });
    };
    const element = ref.current;
    let observer: IntersectionObserver | undefined;
    if (element && typeof IntersectionObserver !== "undefined") {
      observer = new IntersectionObserver((entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          start();
          observer?.disconnect();
        }
      });
      observer.observe(element);
    } else {
      start();
    }
    return () => {
      live = false;
      observer?.disconnect();
    };
  }, [name, format, size, modified, key]);

  return (
    <span className="print-lab-library-thumb" ref={ref}>
      {image?.key === key && image.src ? (
        <img src={image.src} alt={`Thumbnail of ${baseName(name)}`} />
      ) : (
        <span aria-hidden="true">{format.toUpperCase()}</span>
      )}
    </span>
  );
}

export function ModelLibrary({
  models,
  picked,
  busy,
  dragging,
  revision,
  onPick,
  onRename,
  onDelete,
  onRefresh,
}: Props) {
  const [collapsed, setCollapsed] = useState(savedCollapsed);
  const contentId = useId();
  const [query, setQuery] = useState("");
  const [format, setFormat] = useState("all");
  const [scope, setScope] = useState<Scope>("all");
  const [sort, setSort] = useState<Sort>("name");
  const [editing, setEditing] = useState<Editing>({ kind: "none" });

  const groups = useMemo(() => {
    const terms = query.toLowerCase().split(/\s+/).filter(Boolean);
    const filtered = models
      .filter((model) => {
        if (format !== "all" && model.format !== format) return false;
        if (scope === "models" && model.splitOf !== undefined) return false;
        if (scope === "splits" && model.splitOf === undefined) return false;
        const text = model.name.toLowerCase();
        return terms.every((term) => text.includes(term));
      })
      .sort((a, b) => {
        let order = 0;
        switch (sort) {
          case "name":
            break;
          case "modified":
            order = (b.modified ?? 0) - (a.modified ?? 0);
            break;
          case "size":
            order = (b.size ?? 0) - (a.size ?? 0);
            break;
          default: {
            const exhaustive: never = sort;
            return exhaustive;
          }
        }
        return order || a.name.localeCompare(b.name);
      });

    const result: { key: string; parent?: string; models: ModelFile[] }[] = [];
    const top = filtered.filter((model) => model.splitOf === undefined);
    const splits = new Map<string, ModelFile[]>();
    for (const model of filtered) {
      if (model.splitOf === undefined) continue;
      const parts = splits.get(model.splitOf);
      if (parts) parts.push(model);
      else splits.set(model.splitOf, [model]);
    }
    const topOnly: ModelFile[] = [];
    for (const model of top) {
      const parent = stem(model.name);
      const parts = splits.get(parent);
      if (parts) {
        if (topOnly.length) {
          result.push({ key: `top:${topOnly[0].name}`, models: topOnly.splice(0) });
        }
        result.push({ key: `split:${parent}`, parent, models: [model, ...parts] });
        splits.delete(parent);
      } else {
        topOnly.push(model);
      }
    }
    if (topOnly.length) result.push({ key: `top:${topOnly[0].name}`, models: topOnly });
    for (const [parent, parts] of splits) {
      result.push({ key: `split:${parent}`, parent, models: parts });
    }
    return result;
  }, [models, query, format, scope, sort]);

  const count = groups.reduce((sum, group) => sum + group.models.length, 0);
  const activeName = picked ? baseName(picked) : "Sample cube";

  function toggleCollapsed() {
    const next = !collapsed;
    setCollapsed(next);
    try {
      localStorage.setItem(COLLAPSED_KEY, String(next));
    } catch {
      // The library still collapses and expands when storage is unavailable.
    }
  }

  return (
    <section
      className="print-lab-library"
      aria-label="Model library"
      data-dragging={dragging || undefined}
      data-collapsed={collapsed || undefined}
      title={collapsed ? "Drop STL, 3MF, OBJ, or GLB files here to import them." : undefined}
    >
      <div className="print-lab-library-head">
        <h3>Model library</h3>
        {collapsed ? (
          <>
            <strong className="print-lab-library-active" title={picked || "Sample cube"}>
              {dragging ? "Drop to import these models." : activeName}
            </strong>
            <span className="print-lab-library-count">
              {models.length} {models.length === 1 ? "model" : "models"}
            </span>
          </>
        ) : (
          <>
            <button type="button" aria-pressed={picked === ""} onClick={() => onPick("")}>
              Sample cube
            </button>
            <button type="button" onClick={onRefresh} disabled={busy}>
              Refresh models
            </button>
          </>
        )}
        <button
          type="button"
          className="print-lab-library-toggle"
          aria-label={collapsed ? "Expand model library" : "Collapse model library"}
          aria-expanded={!collapsed}
          aria-controls={contentId}
          onClick={toggleCollapsed}
        >
          <span aria-hidden="true">{collapsed ? "▸" : "▾"}</span>{" "}
          {collapsed ? "Expand" : "Collapse"}
        </button>
      </div>
      <div id={contentId} hidden={collapsed}>
        <div className="print-lab-library-filters">
          <label>
            Search models
            <input
              type="search"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder="Model or split part name"
            />
          </label>
          <label>
            Format
            <select value={format} onChange={(event) => setFormat(event.target.value)}>
              <option value="all">All formats</option>
              <option value="stl">STL</option>
              <option value="3mf">3MF</option>
              <option value="obj">OBJ</option>
              <option value="glb">GLB</option>
            </select>
          </label>
          <label>
            Show
            <select
              value={scope}
              onChange={(event) => {
                const value = event.target.value;
                if (value === "all" || value === "models" || value === "splits") setScope(value);
              }}
            >
              <option value="all">All models and parts</option>
              <option value="models">Original models</option>
              <option value="splits">Split parts</option>
            </select>
          </label>
          <label>
            Sort by
            <select
              value={sort}
              onChange={(event) => {
                const value = event.target.value;
                if (value === "name" || value === "modified" || value === "size") setSort(value);
              }}
            >
              <option value="name">Name</option>
              <option value="modified">Recently modified</option>
              <option value="size">Largest first</option>
            </select>
          </label>
        </div>
        <p className="print-lab-library-hint">
          {dragging ? "Drop to import these models." : "Drop STL, 3MF, OBJ, or GLB files here to import them."}
        </p>
        {models.length > 0 && count === 0 && <p role="status">No models match your search or filters.</p>}
        <div className="print-lab-library-list">
          {groups.map((group) => (
            <div
              key={group.key}
              role={group.parent !== undefined ? "group" : undefined}
              aria-label={group.parent !== undefined ? `Split parts of ${group.parent}` : undefined}
            >
              {group.parent !== undefined && (
                <h4>
                  {group.parent} <span>· Split parts</span>
                </h4>
              )}
              <ul className="print-lab-library-grid">
                {group.models.map((model) => {
                  const selected = picked === model.name;
                  const edit = editing.kind !== "none" && editing.name === model.name ? editing : null;
                  return (
                    <li key={model.name} className="print-lab-library-card" data-selected={selected || undefined}>
                      <button
                        type="button"
                        className="print-lab-library-open"
                        aria-label={`Open ${model.name}`}
                        aria-pressed={selected}
                        title={model.name}
                        onClick={() => onPick(model.name)}
                      >
                        <Thumbnail model={model} revision={revision} />
                        <span className="print-lab-library-info">
                          <strong>{baseName(model.name)}</strong>
                          {model.splitOf !== undefined && <span>Split part of {model.splitOf}</span>}
                          <span>
                            {model.format.toUpperCase()} · {fileSize(model.size)}
                          </span>
                          {model.modified !== undefined && (
                            <span>
                              Modified{" "}
                              <time dateTime={new Date(model.modified).toISOString()}>
                                {new Date(model.modified).toLocaleString()}
                              </time>
                            </span>
                          )}
                        </span>
                      </button>
                      {edit?.kind === "rename" ? (
                        <form
                          className="print-lab-library-edit"
                          onSubmit={(event) => {
                            event.preventDefault();
                            void onRename(model.name, edit.value).then((ok) => {
                              if (ok) setEditing({ kind: "none" });
                            });
                          }}
                        >
                          <label>
                            New name
                            <input
                              autoFocus
                              value={edit.value}
                              disabled={busy}
                              onChange={(event) =>
                                setEditing({ kind: "rename", name: model.name, value: event.target.value })
                              }
                              onKeyDown={(event) => {
                                if (event.key === "Escape") setEditing({ kind: "none" });
                              }}
                            />
                          </label>
                          <div>
                            <button type="submit" disabled={busy || !edit.value.trim()}>
                              Save name
                            </button>
                            <button type="button" disabled={busy} onClick={() => setEditing({ kind: "none" })}>
                              Cancel
                            </button>
                          </div>
                        </form>
                      ) : edit?.kind === "delete" ? (
                        <div
                          className="print-lab-library-edit"
                          role="group"
                          aria-label={`Confirm deletion of ${model.name}`}
                        >
                          <p>
                            Delete <strong>{model.name}</strong>? It will be moved to the{" "}
                            <code>print-lab-trash</code> folder, where you can recover it.
                            {models.some((other) => other.splitOf === stem(model.name)) &&
                              model.splitOf === undefined &&
                              " Its split parts will stay in the library."}
                          </p>
                          <div>
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => {
                                void onDelete(model.name).then((ok) => {
                                  if (ok) setEditing({ kind: "none" });
                                });
                              }}
                            >
                              Confirm delete
                            </button>
                            <button
                              type="button"
                              autoFocus
                              disabled={busy}
                              onClick={() => setEditing({ kind: "none" })}
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                      ) : (
                        <div className="print-lab-library-actions">
                          <button
                            type="button"
                            disabled={busy}
                            aria-label={`Rename ${model.name}`}
                            onClick={() =>
                              setEditing({ kind: "rename", name: model.name, value: baseName(model.name) })
                            }
                          >
                            Rename
                          </button>
                          <button
                            type="button"
                            disabled={busy}
                            aria-label={`Delete ${model.name}`}
                            onClick={() => setEditing({ kind: "delete", name: model.name })}
                          >
                            Delete
                          </button>
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}
