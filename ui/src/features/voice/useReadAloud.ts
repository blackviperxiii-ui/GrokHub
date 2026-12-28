import { useCallback, useEffect, useRef, useState } from "react";
import { voicePieces, voiceSpeak } from "../../api";
import { errorText } from "../../errorText";
import { fetchRemoteTtsAudio } from "../../transport";

export const NOTHING_TO_READ = "There is nothing to read aloud in that reply.";
export const CANT_PLAY = "Couldn't play that reply's audio.";

interface Playing {
  /** Settles when it ends or is stopped; rejects when it can't play. */
  done: Promise<void>;
  stop: () => void;
}

function play(src: string): Playing {
  const audio = new Audio(src);
  let end = () => {};
  const done = new Promise<void>((resolve, reject) => {
    end = resolve;
    audio.onended = () => resolve();
    audio.onerror = () => reject(new Error(CANT_PLAY));
    audio.play().catch(reject);
  });
  return {
    done,
    stop: () => {
      end();
      audio.pause();
    },
  };
}

/** The page may only play `data:` audio (its content policy), not `blob:`. */
function dataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error(CANT_PLAY));
    reader.readAsDataURL(blob);
  });
}

/** A chat's Listen buttons: reads one finished reply aloud at a time.
 *
 * The desktop voices it in pieces, the next one while this one plays, so a
 * long reply starts soon and a stopped one wastes at most one piece. The web
 * app gets the whole reply as one file from the paired desktop. Leaving the
 * chat stops it, and so does `hushed`. */
export function useReadAloud({
  conversationId,
  remote,
  hushed,
  onError,
}: {
  conversationId: string;
  remote: boolean;
  /** Nothing may be read: another page is showing, or voice mode has the
   * speakers. */
  hushed: boolean;
  onError: (message: string) => void;
}) {
  /** The reply being read, by the id its button gave. */
  const [speakingId, setSpeakingId] = useState<string | null>(null);
  const playing = useRef<Playing | null>(null);
  const run = useRef(0);

  const stop = useCallback(() => {
    run.current += 1;
    playing.current?.stop();
    playing.current = null;
    setSpeakingId(null);
  }, []);
  useEffect(() => stop, [conversationId, hushed, stop]);

  async function read(text: string, live: () => boolean) {
    async function hear(src: string) {
      playing.current = play(src);
      await playing.current.done;
    }
    if (remote) {
      const { blob } = await fetchRemoteTtsAudio(text, conversationId);
      const src = await dataUrl(blob);
      if (live()) await hear(src);
      return;
    }
    const pieces = await voicePieces(text);
    if (!live()) return;
    if (pieces.length === 0) throw new Error(NOTHING_TO_READ);
    let next = voiceSpeak(pieces[0], conversationId);
    for (const after of [...pieces.slice(1), null]) {
      const spoken = await next;
      if (!live()) return;
      if (after !== null) {
        next = voiceSpeak(after, conversationId);
        // Its failure is told when its turn to play comes.
        next.catch(() => {});
      }
      await hear(`data:${spoken.mime};base64,${spoken.audio}`);
      if (!live()) return;
    }
  }

  /** Reads the reply, or stops when it is the one being read. */
  function toggle(id: string, text: string) {
    const again = speakingId === id;
    stop();
    if (again) return;
    const mine = run.current;
    const live = () => run.current === mine;
    setSpeakingId(id);
    read(text, live).then(
      () => {
        if (live()) stop();
      },
      (err: unknown) => {
        if (!live()) return;
        stop();
        onError(errorText(err));
      },
    );
  }

  return { speakingId, toggle };
}
