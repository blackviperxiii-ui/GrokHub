import { expect, it, vi } from "vitest";
import { announcePersonalWrite, subscribePersonalChanges } from "./personalChanges";

it("notifies other panes only after a successful Personal write and stops at unsubscribe", async () => {
  const received = vi.fn();
  const unsubscribe = subscribePersonalChanges(received);
  try {
    let complete!: (notes: object) => void;
    const write = announcePersonalWrite(new Promise<object>((resolve) => { complete = resolve; }));
    expect(received).not.toHaveBeenCalled();

    const result = { rows: [{ text: "Not sent in the event" }] };
    complete(result);
    expect(await write).toBe(result);
    expect(received).toHaveBeenCalledTimes(1);
    expect((received.mock.calls[0]?.[0] as Event & { detail?: unknown }).detail).toBeUndefined();

    await expect(announcePersonalWrite(Promise.reject(Error("could not save")))).rejects.toThrow("could not save");
    expect(received).toHaveBeenCalledTimes(1);
  } finally {
    unsubscribe();
  }
  await announcePersonalWrite(Promise.resolve());
  expect(received).toHaveBeenCalledTimes(1);
});
