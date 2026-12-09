import { useCallback, useEffect, useState } from "react";
import { codeProjects } from "../../api";
import {
  DEVELOPER_SETTINGS_EVENT,
  detectDeveloperSettings,
  loadCodeTabOpened,
  loadShowDeveloperSettings,
  saveShowDeveloperSettings,
} from "./detectedTools";

export interface DeveloperSettingsState {
  visible: boolean;
  showDeveloper: boolean;
  codeTabOpened: boolean;
  codeProjectsCount: number;
  setShowDeveloper: (on: boolean) => void;
}

/** Shared hook tracking whether developer-only Settings sections/controls should be visible. */
export function useDeveloperSettings(enabled = true, refreshTrigger?: unknown): DeveloperSettingsState {
  const [showDeveloper, setShowDeveloperState] = useState<boolean>(() => loadShowDeveloperSettings());
  const [codeTabOpened, setCodeTabOpened] = useState<boolean>(() => loadCodeTabOpened());
  const [codeProjectsCount, setCodeProjectsCount] = useState(0);

  useEffect(() => {
    const syncFlags = () => {
      setShowDeveloperState(loadShowDeveloperSettings());
      setCodeTabOpened(loadCodeTabOpened());
    };
    window.addEventListener(DEVELOPER_SETTINGS_EVENT, syncFlags);
    window.addEventListener("storage", syncFlags);
    return () => {
      window.removeEventListener(DEVELOPER_SETTINGS_EVENT, syncFlags);
      window.removeEventListener("storage", syncFlags);
    };
  }, []);

  useEffect(() => {
    let readProjects: typeof codeProjects | undefined;
    try {
      readProjects = typeof codeProjects === "function" ? codeProjects : undefined;
    } catch {
      readProjects = undefined;
    }
    if (!enabled || !readProjects) {
      return;
    }
    let live = true;
    Promise.resolve()
      .then(() => readProjects!())
      .then(
        (list) => {
          if (live && list && Array.isArray(list.projects)) {
            setCodeProjectsCount(list.projects.length);
          }
        },
        () => {
          // Non-fatal: partial test mocks or desktop bridge errors default to 0 projects.
        },
      );
    return () => {
      live = false;
    };
  }, [enabled, refreshTrigger]);

  const setShowDeveloper = useCallback((on: boolean) => {
    setShowDeveloperState(saveShowDeveloperSettings(on));
  }, []);

  const activeProjectsCount = enabled ? codeProjectsCount : 0;

  return {
    visible: detectDeveloperSettings({ codeProjectsCount: activeProjectsCount, codeTabOpened, showDeveloper }),
    showDeveloper,
    codeTabOpened,
    codeProjectsCount: activeProjectsCount,
    setShowDeveloper,
  };
}
