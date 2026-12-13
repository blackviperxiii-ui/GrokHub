import { reloadUi } from "./reloadUi";

/** Plain-language copy shown when a pane's render throws. */
export const PAGE_ERROR_MESSAGE = "This page hit a snag. Try again to reload just this page.";

/** Why Reload everything is the second choice on a page error. */
export const PAGE_RELOAD_NOTE = "Reload everything restarts the whole app and drops unsaved text on other pages.";

/** Root-shell copy when the outer boundary catches a throw. */
export const APP_ERROR_MESSAGE =
  "Something broke in this pane. It was logged under Settings → Error reports.";

type Props = {
  message: string;
  label?: string;
  className?: string;
  onRetry?: () => void;
  retryLabel?: string;
  /** With onRetry, also offer Reload everything and say what it costs. */
  reloadToo?: boolean;
};

/** Shared recovery card: local report already happened; Reload remounts the UI,
 * or onRetry retries the failed section load in place. */
export function ErrorCard({ message, label, className, onRetry, retryLabel, reloadToo }: Props) {
  if (onRetry && reloadToo) {
    return (
      <div role="alert" className={className ?? "card"} aria-label={label}>
        <p>{message}</p>
        <div className="page-error-actions">
          <button type="button" onClick={onRetry}>
            {retryLabel ?? "Retry"}
          </button>
          <button type="button" className="quiet" onClick={reloadUi}>
            Reload everything
          </button>
        </div>
        <p className="note">{PAGE_RELOAD_NOTE}</p>
      </div>
    );
  }
  return (
    <div role="alert" className={className ?? "card"} aria-label={label}>
      <p>{message}</p>
      <button type="button" className="quiet" onClick={() => (onRetry ? onRetry() : reloadUi())}>
        {retryLabel ?? (onRetry ? "Retry" : "Reload")}
      </button>
    </div>
  );
}
