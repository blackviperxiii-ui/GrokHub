import { Component, Suspense, type ErrorInfo, type ReactNode } from "react";
import { reportError } from "../../api";
import { DelayedLoading } from "./DelayedLoading";
import { ErrorCard, PAGE_ERROR_MESSAGE } from "./ErrorCard";

type Props = { shown?: boolean; children: ReactNode };
type State = { error: Error | null };

/** Keeps one pane's render error from taking the whole shell down. */
export class PageBoundary extends Component<Props, State> {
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

  render() {
    if (this.state.error) {
      if (this.props.shown === false) return null;
      return <ErrorCard message={PAGE_ERROR_MESSAGE} />;
    }
    return <Suspense fallback={<DelayedLoading />}>{this.props.children}</Suspense>;
  }
}
