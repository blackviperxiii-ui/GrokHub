import { lazy, StrictMode, Suspense } from "react";
import { createRoot } from "react-dom/client";
import { hideBrowserMenu } from "./browserMenu";
import { ErrorBoundary, installGlobalErrorReporting } from "./features/error-reports/ErrorBoundary";
import "./styles.css";
import { Root } from "./Pair";
import { applyCachedTheme, applyHostOs } from "./theme";

// Paint in last time's theme; Settings corrects it once it loads.
applyCachedTheme();
applyHostOs();
hideBrowserMenu(document);
installGlobalErrorReporting();

const DevOverlay =
  __NYX_DEV_OVERLAY__ && import.meta.env.VITE_PHONE_SMOKE !== "1" && import.meta.env.VITE_AGENTATION !== "0"
    ? lazy(() => import("./DevOverlay"))
    : null;

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <ErrorBoundary label="App">
        <Root />
      </ErrorBoundary>
      {DevOverlay && (
        <Suspense fallback={null}>
          <DevOverlay />
        </Suspense>
      )}
    </StrictMode>,
  );
}

// Phone smoke builds drive their own UI; other builds leave this out.
if (import.meta.env.VITE_PHONE_SMOKE === "1") {
  void import("./phoneSmoke").then((smoke) => smoke.runPhoneSmoke());
}
