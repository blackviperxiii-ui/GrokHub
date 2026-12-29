import { useEffect, useState } from "react";
import { errorText } from "../../errorText";
import { onSliceProgress, sliceCancel, sliceStart, sliceStatus, type SliceJob, type SliceRequest } from "./sliceApi";

/** Events carry the progress; reading it too covers one that got lost. */
const POLL_MS = 2000;

/** A late answer never replaces a newer slice, or brings back one that ended. */
function newer(current: SliceJob | null, next: SliceJob | null): SliceJob | null {
  if (!next || (current && next.id < current.id)) return current;
  if (current?.id === next.id && current.state !== "running" && next.state === "running") return current;
  return next;
}

/** The newest slice. It keeps running when the tab closes, so opening the tab picks it up again. */
export function useSliceJob() {
  const [job, setJob] = useState<SliceJob | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  const [stopping, setStopping] = useState<number | null>(null);
  const running = job?.state === "running" ? job.id : null;

  useEffect(() => {
    let live = true;
    let stop: (() => void) | undefined;
    onSliceProgress((next) => {
      if (live) setJob((current) => newer(current, next));
    }).then(
      (unlisten) => {
        if (live) stop = unlisten;
        else unlisten();
      },
      () => {
        // Reading the state below still follows the slice.
      },
    );
    return () => {
      live = false;
      stop?.();
    };
  }, []);

  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const read = () => {
      sliceStatus()
        .then(
          (next) => {
            if (!live) return;
            setReadError(null);
            setJob((current) => newer(current, next));
          },
          (err) => {
            if (live) setReadError(`Couldn't read the slicing progress: ${errorText(err)}`);
          },
        )
        .finally(() => {
          if (live && running !== null) timer = setTimeout(read, POLL_MS);
        });
    };
    read();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [running]);

  /** Resolves with the slice that started, or with why it couldn't. */
  async function start(request: SliceRequest): Promise<SliceJob | string> {
    setError(null);
    setStarting(true);
    try {
      const next = await sliceStart(request);
      setJob((current) => newer(current, next));
      return next;
    } catch (err) {
      setError(errorText(err));
      return errorText(err);
    } finally {
      setStarting(false);
    }
  }

  async function stop(id: number) {
    setStopping(id);
    try {
      await sliceCancel(id);
    } catch (err) {
      setStopping(null);
      setError(`Couldn't stop slicing: ${errorText(err)}`);
    }
  }

  return { job, error: error ?? readError, starting, stopping: running !== null && stopping === running, start, stop };
}
