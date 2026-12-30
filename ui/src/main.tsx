import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { hideBrowserMenu } from "./browserMenu";
import { ErrorBoundary, installGlobalErrorReporting } from "./features/error-reports/ErrorBoundary";
import { startPulseModels } from "./features/pulse-models/worker";
import { registerPwa } from "./pwa";
import "./styles.css";
import { Root } from "./Pair";
import { applyCachedTheme, applyHostOs } from "./theme";

// Paint in last time's theme; Settings corrects it once it loads.
applyCachedTheme();
applyHostOs();
hideBrowserMenu(document);
installGlobalErrorReporting();
registerPwa();
startPulseModels();

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <ErrorBoundary label="App">
        <Root />
      </ErrorBoundary>
    </StrictMode>,
  );
}

// Phone smoke builds drive their own UI; other builds leave this out.
if (import.meta.env.VITE_PHONE_SMOKE === "1") {
  void import("./phoneSmoke").then((smoke) => smoke.runPhoneSmoke());
}
