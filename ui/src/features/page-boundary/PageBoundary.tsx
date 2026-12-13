import { Component, Suspense, type ErrorInfo, type ReactNode } from "react";
import { reportError } from "../../api";
import { DelayedLoading } from "./DelayedLoading";
import { PAGE_ERROR_MESSAGE, PAGE_RELOAD_NOTE } from "./ErrorCard";
import { reloadUi } from "./reloadUi";
import { RetryAttempt } from "./retryableLazy";

type Props = { shown?: boolean; children: ReactNode };
type State = { error: Error | null; attempt: number };

/** Keeps one pane's render error from taking the whole shell down. Try again
 * re-renders only this pane, so other pages keep their typed text. */
export class PageBoundary extends Component<Props, State> {
  state: State = { error: null, attempt: 0 };

  static getDerivedStateFromError(error: Error): Partial<State> {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    const stack = [error.stack ?? "", info.componentStack ?? ""].filter(Boolean).join("\n");
    void reportError("ui", error.message || "UI render error", stack).catch(() => {
      /* reporting must not throw into the boundary loop */
    });
  }

  private retry = () => {
    this.setState((s) => ({ error: null, attempt: s.attempt + 1 }));
  };

  render() {
    if (this.state.error) {
      if (this.props.shown === false) return null;
      return (
        <div role="alert" className="card page-error">
          <p>{PAGE_ERROR_MESSAGE}</p>
          <div className="page-error-actions">
            <button type="button" onClick={this.retry}>
              Try again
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
      <RetryAttempt.Provider value={this.state.attempt}>
        <Suspense fallback={<DelayedLoading />}>{this.props.children}</Suspense>
      </RetryAttempt.Provider>
    );
  }
}
