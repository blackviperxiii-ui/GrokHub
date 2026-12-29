import { Component, type ReactNode } from "react";

/** Keeps a page alive when the 3D canvas can't start, such as on a device
 * without WebGL. `hint` says what the person can still do, and
 * `tools` are controls from inside the preview that work without it. */
export class PreviewBoundary extends Component<{ hint: string; tools?: ReactNode; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  render() {
    if (!this.state.failed) return this.props.children;
    return (
      <>
        <p role="alert">3D rendering is unavailable on this device. {this.props.hint}</p>
        {this.props.tools}
      </>
    );
  }
}
