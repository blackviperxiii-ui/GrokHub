import { Component, type ErrorInfo, type ReactNode } from "react";
import { reportError } from "../../api";

type Props = { children: ReactNode; label?: string };
type State = { error: Error | null };

/** Catches render errors, reports them through the self-heal pipeline, and
 * shows a reload affordance. Never includes chat text. */
export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    const stack = [error.stack ?? "", info.componentStack ?? ""].filter(Boolean).join("\n");
    void reportError("ui", error.message || "UI render error", stack).catch(() => {
      /* reporting must not throw into the boundary loop */
    });
  }

  render(): ReactNode {
    if (this.state.error) {
      return (
        <div className="error-boundary" role="alert" aria-label={this.props.label ?? "UI error"}>
          <p>Something broke in this pane. It was logged under Settings → Error reports.</p>
          <button type="button" onClick={() => this.setState({ error: null })}>
            Try again
          </button>
        </div>
      );
    }
    return this.props.children;
  }
}

/** Wire window-level errors into the same pipeline once. */
export function installGlobalErrorReporting(): void {
  if (typeof window === "undefined") return;
  const w = window as Window & { __ghErrorHook?: boolean };
  if (w.__ghErrorHook) return;
  w.__ghErrorHook = true;

  window.addEventListener("error", (ev) => {
    const msg = ev.message || "Unhandled error";
    const stack = ev.error instanceof Error ? (ev.error.stack ?? "") : "";
    void reportError("ui", msg, stack).catch(() => undefined);
  });

  window.addEventListener("unhandledrejection", (ev) => {
    const reason = ev.reason;
    const msg =
      reason instanceof Error
        ? reason.message
        : typeof reason === "string"
          ? reason
          : "Unhandled promise rejection";
    const stack = reason instanceof Error ? (reason.stack ?? "") : "";
    void reportError("ui", msg, stack).catch(() => undefined);
  });
}
