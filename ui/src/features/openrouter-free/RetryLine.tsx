import { useEffect, useState } from "react";

/** The seconds left until `until`, looked at each second. */
function useSecondsLeft(until: number): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => {
      const at = Date.now();
      setNow(at);
      if (at >= until) window.clearInterval(timer);
    }, 1000);
    return () => window.clearInterval(timer);
  }, [until]);
  return Math.max(0, Math.ceil((until - now) / 1000));
}

/** The rate-limit line on a reply that waits. It counts down, and goes when
 * the reply does. */
export function RetryCountdown({ until, text }: { until: number; text: string }) {
  const left = useSecondsLeft(until);
  return (
    <>
      <span role="status">{text}</span>
      {left > 0 && <span aria-hidden="true">{` in ${left} s`}</span>}
    </>
  );
}
