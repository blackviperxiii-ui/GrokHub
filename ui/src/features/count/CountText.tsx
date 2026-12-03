import { useCountTo } from "./useCountTo";

/** A whole number that counts to its new value; `format` shapes the text. */
export function CountText({ value, format }: { value: number; format?: (n: number) => string }) {
  const shown = Math.round(useCountTo(value));
  return <>{format ? format(shown) : String(shown)}</>;
}
