import { describe, expect, it } from "vitest";
import type { Staged } from "../api-types/apiTypes";
import { adoptOutcomes, openSession, setOpen, stageFiles, type StageIo } from "./attachSession";

function staged(name: string): Staged {
  return { path: `/attach/${name}`, name, kind: "text", label: `File ${name}`, status: null };
}

/** Desktop staging that waits until the test lets each call finish. */
function desktop() {
  const waiting: (() => void)[] = [];
  const unstaged: string[] = [];
  const io: StageIo = {
    limit: () => 1024,
    tooBig: (name) => `${name}: file is too large`,
    fit: async (file) => ({ name: file.name, blob: file }),
    stage: (id, name) =>
      new Promise<Staged>((resolve) => {
        waiting.push(() => resolve(staged(`${id}-${name}`)));
      }),
    unstage: (id, path) => {
      unstaged.push(`${id} ${path}`);
    },
  };
  /** Finishes every staging call made so far, and the ones they lead to. */
  async function finishAll() {
    for (let round = 0; round < 50; round++) {
      await new Promise((r) => setTimeout(r, 0));
      const now = waiting.splice(0);
      if (now.length === 0) return;
      for (const go of now) go();
    }
  }
  return { io, unstaged, finishAll };
}

const files = (prefix: string, n: number) => Array.from({ length: n }, (_, i) => new File(["x"], `${prefix}${i}.txt`));

describe("stageFiles", () => {
  it("two pastes at once never stage more than the limit between them", async () => {
    const { io, finishAll } = desktop();
    const session = openSession("chat-a");
    const first = stageFiles(session, files("a", 6), io);
    const second = stageFiles(session, files("b", 6), io);
    await finishAll();
    const outcomes = [...((await first) ?? []), ...((await second) ?? [])];

    expect(session.chips.length).toBe(10);
    expect(session.pending).toBe(0);
    const refused = outcomes.filter((o) => o.error).map((o) => o.error?.replace(/^[ab]\d\.txt: /, ""));
    expect(refused).toEqual(["too many attachments", "too many attachments"]);
  });

  it("a chat left mid-stage gets no chips, and the copies made for it are removed", async () => {
    const { io, unstaged, finishAll } = desktop();
    const left = openSession("chat-a");
    const pending = stageFiles(left, files("a", 2), io);
    setOpen(left, false);
    await finishAll();

    expect(await pending).toBeNull();
    expect(left.chips).toEqual([]);
    expect(unstaged).toEqual(["chat-a /attach/chat-a-a0.txt"]);
  });

  it("a refusal reads as a plain sentence, not an error dump", async () => {
    const { io } = desktop();
    io.stage = () => Promise.reject(new Error("Error: disk is full\n    at stage (attach.js:10:3)"));
    const outcomes = await stageFiles(openSession("chat-a"), files("a", 1), io);
    expect(outcomes).toEqual([{ staged: null, error: "disk is full" }]);
  });
});

describe("adoptOutcomes", () => {
  it("files picked for a chat that was left are removed, not shown", () => {
    const removed: string[] = [];
    const session = openSession("chat-a");
    setOpen(session, false);
    const got = adoptOutcomes(session, [{ staged: staged("a.txt"), error: null }], (id, path) =>
      removed.push(`${id} ${path}`),
    );
    expect(got).toBeNull();
    expect(session.chips).toEqual([]);
    expect(removed).toEqual(["chat-a /attach/a.txt"]);
  });
});
