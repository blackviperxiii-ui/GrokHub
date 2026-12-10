import { reloadUi } from "./reloadUi";

/** Plain-language copy shown when a pane's render throws. */
export const PAGE_ERROR_MESSAGE = "This page hit a snag. Reload to keep going.";

/** Root-shell copy when the outer boundary catches a throw. */
export const APP_ERROR_MESSAGE =
  "Something broke in this pane. It was logged under Settings → Error reports.";

type Props = {
  message: string;
  label?: string;
  className?: string;
  onRetry?: () => void;
  retryLabel?: string;
};

/** Shared recovery card: local report already happened; Reload remounts the UI,
 * or onRetry retries the failed section load in place. */
export function ErrorCard({ message, label, className, onRetry, retryLabel }: Props) {
  return (
    <div role="alert" className={className ?? "card"} aria-label={label}>
      <p>{message}</p>
      <button type="button" className="quiet" onClick={() => (onRetry ? onRetry() : reloadUi())}>
        {retryLabel ?? (onRetry ? "Retry" : "Reload")}
      </button>
    </div>
  );
}
