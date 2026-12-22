/** Live run state for a chat that is not on screen. Events keep landing
 * here so returning to the chat shows the reply as it stands. */

export type ParkedRun<T> = {
  items: T[];
  error: string | null;
  busy: boolean;
  replyDone: boolean;
  held: string[];
};

export function emptyParked<T>(): ParkedRun<T> {
  return { items: [], error: null, busy: false, replyDone: false, held: [] };
}

/** Apply one updater to a parked chat's items, creating the slot if needed. */
export function parkItems<T>(
  parked: Map<string, ParkedRun<T>>,
  id: string,
  update: (items: T[]) => T[],
): ParkedRun<T> {
  const run = parked.get(id) ?? emptyParked<T>();
  run.items = update(run.items);
  parked.set(id, run);
  return run;
}
