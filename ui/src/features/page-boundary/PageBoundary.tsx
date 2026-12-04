import { Component, type ReactNode } from "react";

/** Keeps one pane's render error from taking the whole shell down. */
export class PageBoundary extends Component<{ shown?: boolean; children: ReactNode }, { error: Error | null }> {
  state: { error: Error | null } = { error: null };

  static getDerivedStateFromError(error: Error): { error: Error } {
    return { error };
  }

  render() {
    if (this.state.error) {
      if (this.props.shown === false) return null;
      return (
        <div role="alert" className="card">
          <p>This page hit a snag: {this.state.error.message || "Unexpected error"}</p>
          <button type="button" className="quiet" onClick={() => this.setState({ error: null })}>
            Try again
          </button>
        </div>
      );
    }
    return this.props.children;
  }
}
