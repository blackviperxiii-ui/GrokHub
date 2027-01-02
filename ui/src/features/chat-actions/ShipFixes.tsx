import type { Review, SecretHit } from "../../api";

/** What the app says about the commit message alone. */
const MESSAGE_BLOCKS = [
  "Write a commit message.",
  "The first line of the commit message is longer than 200 characters.",
  "The commit message holds a NUL character.",
];

export function onlyMessageBlocks(blocked: string[]): boolean {
  return blocked.length > 0 && blocked.every((why) => MESSAGE_BLOCKS.includes(why));
}

const SECRET_WORDS: Record<SecretHit["kind"], string> = {
  name: "a file that holds secrets",
  held: "one of this project's secrets",
  shape: "looks like a key or a password",
};

const SECRETS_SHOWN = 20;

function place(hit: SecretHit): string {
  return hit.line === null ? hit.path : `${hit.path}:${hit.line}`;
}

/** `path:line@<id>`: the commit that holds the line, or the folder's tree
 * for an uncommitted one (crates/nyx-code/src/commit.rs). */
function allowKey(hit: SecretHit, tree: string): string {
  return `${place(hit)}@${hit.commit ?? tree}`;
}

/** The open blockers of a review, each with Waive. */
export function WaiveBlockers({
  review,
  busy,
  onWaive,
}: {
  review: Review;
  busy: boolean;
  onWaive: (index: number) => void;
}) {
  const open = review.findings
    .map((finding, index) => ({ finding, index }))
    .filter(({ finding, index }) => finding.severity === "high" && !review.waived?.includes(index));
  if (open.length === 0) return null;
  return (
    <ul className="chat-action-files" aria-label="Review blockers">
      {open.map(({ finding, index }) => (
        <li key={index} className="chat-action-file">
          <span className="chat-action-subject">{finding.text}</span>
          <span className="chat-action-controls">
            <button type="button" aria-label={`Waive: ${finding.text}`} disabled={busy} onClick={() => onWaive(index)}>
              Waive
            </button>
          </span>
        </li>
      ))}
    </ul>
  );
}

/** Where the secret scan flagged something. With `onAllow`, a line that
 * only looks like a secret can be allowed. */
export function FlaggedPlaces({
  hits,
  tree,
  allowed,
  busy,
  onAllow,
}: {
  hits: SecretHit[];
  tree: string;
  allowed: string[];
  busy: boolean;
  onAllow?: (allowed: string[]) => void;
}) {
  if (hits.length === 0) return null;
  const more = hits.length - SECRETS_SHOWN;
  // Past the limit the open ones come first, so each can be reached.
  const shown = more > 0 ? [...hits].sort((a, b) => Number(!!a.allowed) - Number(!!b.allowed)) : hits;
  return (
    <ul className="chat-action-files" aria-label="Flagged places">
      {shown.slice(0, SECRETS_SHOWN).map((hit) => {
        const key = allowKey(hit, tree);
        const at = place(hit);
        return (
          <li key={key} className="chat-action-file">
            <span className="chat-action-subject">
              <code>{at}</code> {SECRET_WORDS[hit.kind]}
              {hit.commit && ` · in commit ${hit.commit.slice(0, 8)}`}
              {hit.allowed && " · allowed"}
            </span>
            {onAllow && hit.kind === "shape" && (!hit.allowed || allowed.includes(key)) && (
              <span className="chat-action-controls">
                {hit.allowed ? (
                  <button
                    type="button"
                    aria-label={`Undo allowing ${at}`}
                    disabled={busy}
                    onClick={() => onAllow(allowed.filter((one) => one !== key))}
                  >
                    Undo
                  </button>
                ) : (
                  <button
                    type="button"
                    aria-label={`Allow ${at}`}
                    disabled={busy}
                    onClick={() => onAllow([...allowed, key])}
                  >
                    Allow
                  </button>
                )}
              </span>
            )}
          </li>
        );
      })}
      {more > 0 && <li className="chat-action-file">and {more} more</li>}
    </ul>
  );
}
