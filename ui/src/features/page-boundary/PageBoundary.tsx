import { Component, Suspense, type ErrorInfo, type ReactNode } from "react";
import { reportError } from "../../api";
import { DelayedLoading } from "./DelayedLoading";
import { ErrorCard, PAGE_ERROR_MESSAGE } from "./ErrorCard";
import { nextRetryGeneration, RetryAttempt } from "./retryableLazy";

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
    this.setState({ error: null, attempt: nextRetryGeneration() });
  };

  render() {
    if (this.state.error) {
      if (this.props.shown === false) return null;
      return (
        <ErrorCard
          message={PAGE_ERROR_MESSAGE}
          className="card page-error"
          onRetry={this.retry}
          retryLabel="Try again"
          reloadToo
        />
      );
    }
    return (
      <RetryAttempt.Provider value={this.state.attempt}>
        <Suspense fallback={<DelayedLoading />}>{this.props.children}</Suspense>
      </RetryAttempt.Provider>
    );
  }
}
