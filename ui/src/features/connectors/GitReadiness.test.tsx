import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { GithubReadiness } from "../../api";

const api = vi.hoisted(() => ({
  getGithubReadiness: vi.fn<() => Promise<GithubReadiness>>(),
  ensureGithubReadiness: vi.fn<() => Promise<GithubReadiness>>(),
}));

const transport = vi.hoisted(() => ({
  subscribe: vi.fn(),
  call: vi.fn<(command: string, args?: Record<string, unknown>) => Promise<GithubReadiness>>(),
}));

const external = vi.hoisted(() => ({
  openExternal: vi.fn(() => Promise.resolve()),
}));

vi.mock("../../api", () => api);
vi.mock("../../transport", () => transport);
vi.mock("../../external", () => external);

import {
  AUTO_CHECKING_LABEL,
  CHANGED_EVENT,
  CHECK_FIX_LABEL,
  CHECKING_LABEL,
  FINISH_SETUP_LABEL,
  GitReadiness,
} from "./GitReadiness";

function ready(): GithubReadiness {
  return {
    state: "ready",
    summary: "GitHub connected · Git identity & push ready",
    git: { state: "ready", message: "Git is installed." },
    gh: { state: "ready", message: "GitHub CLI is signed in." },
    identity: { state: "ready", message: "Git identity is set." },
    push: { state: "ready", message: "HTTPS push credentials are ready." },
    details: ["Node.js available", "Rust available"],
    checking: false,
    name: "octo",
    email: "octo@users.noreply.github.com",
  };
}

function missingBoth(): GithubReadiness {
  return {
    ...ready(),
    state: "missing",
    summary: "Git and GitHub CLI aren't installed. Install both, then check again.",
    git: { state: "missing", message: "Git isn't installed. Install Git, then check again." },
    gh: {
      state: "missing",
      message: "GitHub CLI isn't installed. Install it to push and open pull requests, then check again.",
    },
  };
}

function missingGitOnly(): GithubReadiness {
  return {
    ...ready(),
    state: "missing",
    summary: "Git isn't installed. Install Git, then check again.",
    git: { state: "missing", message: "Git isn't installed. Install Git, then check again." },
  };
}

function gitInstalledGhMissing(): GithubReadiness {
  return {
    ...ready(),
    state: "missing",
    summary: "GitHub CLI isn't installed. Install it to push and open pull requests, then check again.",
    git: { state: "ready", message: "Git is installed." },
    gh: {
      state: "missing",
      message: "GitHub CLI isn't installed. Install it to push and open pull requests, then check again.",
    },
  };
}

function ghInstalledSignedOut(): GithubReadiness {
  return {
    ...ready(),
    state: "attention",
    summary: "GitHub connected · Sign in to GitHub CLI to enable push and pull requests.",
    gh: { state: "attention", message: "GitHub CLI is signed out." },
  };
}

async function flushMicrotasks() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

function setVisibility(state: DocumentVisibilityState) {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => state,
  });
}

describe("GitReadiness", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    transport.subscribe.mockReset();
    transport.call.mockReset();
    external.openExternal.mockReset();
    transport.subscribe.mockResolvedValue(() => {});
    api.getGithubReadiness.mockResolvedValue(ready());
    api.ensureGithubReadiness.mockResolvedValue(ready());
    transport.call.mockResolvedValue(ready());
    setVisibility("visible");
  });

  afterEach(() => {
    setVisibility("visible");
  });

  it("loads a read-only snapshot and refreshes from the readiness event", async () => {
    let handler: ((payload: GithubReadiness) => void) | undefined;
    transport.subscribe.mockImplementation(async (_event, next) => {
      handler = next;
      return () => {};
    });
    render(<GitReadiness />);
    expect(await screen.findByText("GitHub connected · Git identity & push ready")).toBeVisible();
    expect(transport.subscribe).toHaveBeenCalledWith(CHANGED_EVENT, expect.any(Function));

    const next = {
      ...ready(),
      summary: "GitHub connected · Sign in to GitHub CLI to enable push and pull requests.",
      gh: { state: "attention" as const, message: "GitHub CLI is signed out." },
    };
    await act(async () => {
      handler?.(next);
    });
    expect(
      screen.getByText("GitHub connected · Sign in to GitHub CLI to enable push and pull requests."),
    ).toBeVisible();
  });

  it("runs ensure once from Check / Fix without a confirmation dialog", async () => {
    render(<GitReadiness />);
    await screen.findByText("GitHub connected · Git identity & push ready");
    await userEvent.click(screen.getByRole("button", { name: CHECK_FIX_LABEL }));
    await waitFor(() => expect(api.ensureGithubReadiness).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByText(/confirm/i)).toBeNull();
  });

  it("shows install links for missing git and gh that open externally", async () => {
    api.getGithubReadiness.mockResolvedValue(missingBoth());
    render(<GitReadiness />);
    await userEvent.click(await screen.findByRole("button", { name: "Install Git" }));
    expect(external.openExternal).toHaveBeenCalledWith("https://git-scm.com/downloads");
    await userEvent.click(screen.getByRole("button", { name: "Install GitHub CLI" }));
    expect(external.openExternal).toHaveBeenCalledWith("https://cli.github.com/");
  });

  it("hides the Windows shell row when the payload omits it", async () => {
    render(<GitReadiness />);
    await screen.findByText("GitHub connected · Git identity & push ready");
    await userEvent.click(screen.getByText("Details"));
    expect(screen.queryByText("Windows shell")).toBeNull();
  });

  it("shows a Windows Group Policy note when present", async () => {
    api.getGithubReadiness.mockResolvedValue({
      ...ready(),
      windowsShell: {
        state: "attention",
        message:
          "PowerShell scripts are restricted by your organization's policy. Nyx will use .cmd launchers where available.",
      },
    });
    render(<GitReadiness />);
    await userEvent.click(await screen.findByText("Details"));
    expect(
      screen.getByText(
        "PowerShell scripts are restricted by your organization's policy. Nyx will use .cmd launchers where available.",
      ),
    ).toBeVisible();
  });

  it("unsubscribes on unmount", async () => {
    const stop = vi.fn();
    transport.subscribe.mockResolvedValue(stop);
    const { unmount } = render(<GitReadiness />);
    await screen.findByText("GitHub connected · Git identity & push ready");
    unmount();
    expect(stop).toHaveBeenCalled();
  });

  it("shows Checking… until the first readiness reply", async () => {
    let resolveReady: ((value: GithubReadiness) => void) | undefined;
    api.getGithubReadiness.mockImplementation(
      () =>
        new Promise<GithubReadiness>((resolve) => {
          resolveReady = resolve;
        }),
    );
    render(<GitReadiness />);
    expect(screen.getByRole("button", { name: CHECKING_LABEL })).toBeDisabled();
    expect(screen.getByLabelText("Git readiness")).toHaveTextContent(CHECKING_LABEL);
    await act(async () => {
      resolveReady?.(ready());
    });
    expect(await screen.findByText("GitHub connected · Git identity & push ready")).toBeVisible();
    expect(screen.getByRole("button", { name: CHECK_FIX_LABEL })).toBeEnabled();
  });

  it("shows a plain error with role=alert instead of String(err)", async () => {
    api.getGithubReadiness.mockRejectedValue(new Error("Git readiness unavailable"));
    render(<GitReadiness />);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Git readiness unavailable");
    expect(alert).not.toHaveTextContent(/^Error:/);

    api.ensureGithubReadiness.mockRejectedValue(new Error("Couldn't fix Git readiness"));
    api.getGithubReadiness.mockResolvedValue(ready());
    await userEvent.click(screen.getByRole("button", { name: CHECK_FIX_LABEL }));
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("Couldn't fix Git readiness"),
    );
    expect(screen.getByRole("alert")).not.toHaveTextContent(/^Error:/);
  });

  it("coalesces focus and visibilitychange into one refresh and shows Git is installed + Finish setup", async () => {
    api.getGithubReadiness.mockResolvedValue(missingGitOnly());
    transport.call.mockResolvedValue(ready());
    render(<GitReadiness />);

    await userEvent.click(await screen.findByRole("button", { name: "Install Git" }));
    act(() => {
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });

    await waitFor(() => expect(transport.call).toHaveBeenCalledTimes(1));
    expect(transport.call).toHaveBeenCalledWith("get_github_readiness", { refresh: true });
    expect(await screen.findByRole("status")).toHaveTextContent("Git is installed");
    expect(screen.getAllByRole("button", { name: FINISH_SETUP_LABEL })).toHaveLength(1);
    expect(api.ensureGithubReadiness).not.toHaveBeenCalled();

    // After detection, focusing again triggers no extra request.
    act(() => {
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await flushMicrotasks();
    expect(transport.call).toHaveBeenCalledTimes(1);

    // Finish setup calls ensureGithubReadiness once and clears the prompt.
    await userEvent.click(screen.getByRole("button", { name: FINISH_SETUP_LABEL }));
    await waitFor(() => expect(api.ensureGithubReadiness).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("button", { name: FINISH_SETUP_LABEL })).toBeNull();
    expect(screen.queryByText("Git is installed")).toBeNull();
  });

  it("detects newly installed GitHub CLI even when signed out (attention state) and handles both tools", async () => {
    api.getGithubReadiness.mockResolvedValue(missingBoth());
    transport.call
      .mockResolvedValueOnce(gitInstalledGhMissing())
      .mockResolvedValueOnce(ghInstalledSignedOut());
    render(<GitReadiness />);

    await userEvent.click(await screen.findByRole("button", { name: "Install Git" }));
    await userEvent.click(screen.getByRole("button", { name: "Install GitHub CLI" }));

    // First return: Git installed, GitHub CLI still missing.
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(transport.call).toHaveBeenCalledTimes(1));
    expect(await screen.findByRole("status")).toHaveTextContent("Git is installed");
    expect(screen.getByRole("button", { name: "Install GitHub CLI" })).toBeVisible();
    expect(screen.getAllByRole("button", { name: FINISH_SETUP_LABEL })).toHaveLength(1);

    // Second return: GitHub CLI installed (signed out => state: "attention").
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(transport.call).toHaveBeenCalledTimes(2));
    expect(await screen.findByRole("status")).toHaveTextContent("Git is installed · GitHub CLI is installed");
    expect(screen.getAllByRole("button", { name: FINISH_SETUP_LABEL })).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "Install GitHub CLI" })).toBeNull();

    // All opened tools detected: listener stops.
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await flushMicrotasks();
    expect(transport.call).toHaveBeenCalledTimes(2);
  });

  it("keeps install link and checks again when the tool is still missing, and stops on manual check or unmount", async () => {
    api.getGithubReadiness.mockResolvedValue(missingGitOnly());
    transport.call.mockResolvedValue(missingGitOnly());
    const { unmount } = render(<GitReadiness />);

    await userEvent.click(await screen.findByRole("button", { name: "Install Git" }));
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(transport.call).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("button", { name: "Install Git" })).toBeVisible();

    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(transport.call).toHaveBeenCalledTimes(2));

    // Manual Check / Fix stops automatic listening.
    await userEvent.click(screen.getByRole("button", { name: CHECK_FIX_LABEL }));
    await waitFor(() => expect(api.ensureGithubReadiness).toHaveBeenCalledTimes(1));
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await flushMicrotasks();
    expect(transport.call).toHaveBeenCalledTimes(2);

    // Unmount cleanup also prevents further refreshes.
    api.ensureGithubReadiness.mockResolvedValue(missingGitOnly());
    await userEvent.click(screen.getByRole("button", { name: CHECK_FIX_LABEL }));
    await userEvent.click(await screen.findByRole("button", { name: "Install Git" }));
    unmount();
    act(() => {
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await flushMicrotasks();
    expect(transport.call).toHaveBeenCalledTimes(2);
  });

  it("stops listening when hidden in React Activity and recovers from an in-flight automatic check", async () => {
    let resolveRefresh: ((value: GithubReadiness) => void) | undefined;
    api.getGithubReadiness.mockResolvedValue(missingGitOnly());
    transport.call.mockImplementation(
      () =>
        new Promise<GithubReadiness>((resolve) => {
          resolveRefresh = resolve;
        }),
    );

    const { rerender } = render(
      <Activity mode="visible">
        <GitReadiness />
      </Activity>,
    );

    await userEvent.click(await screen.findByRole("button", { name: "Install Git" }));
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(transport.call).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("status")).toHaveTextContent(AUTO_CHECKING_LABEL);

    // Hiding the page cleans up listeners and cancels applying the stale response.
    rerender(
      <Activity mode="hidden">
        <GitReadiness />
      </Activity>,
    );
    await act(async () => {
      resolveRefresh?.(ready());
    });
    act(() => {
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await flushMicrotasks();
    expect(transport.call).toHaveBeenCalledTimes(1);
    expect(screen.queryByText("Git is installed")).toBeNull();
  });

  it("does not refresh on focus when no install link was opened", async () => {
    api.getGithubReadiness.mockResolvedValue(missingGitOnly());
    render(<GitReadiness />);
    await screen.findByRole("button", { name: "Install Git" });

    act(() => {
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await flushMicrotasks();
    expect(transport.call).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: CHECK_FIX_LABEL }));
    await waitFor(() => expect(api.ensureGithubReadiness).toHaveBeenCalledTimes(1));
  });

  it("allows only one refresh in flight, ignores hidden visibilitychange, and recovers on error", async () => {
    let rejectFirst: ((reason?: unknown) => void) | undefined;
    api.getGithubReadiness.mockResolvedValue(missingGitOnly());
    transport.call.mockImplementationOnce(
      () =>
        new Promise<GithubReadiness>((_resolve, reject) => {
          rejectFirst = reject;
        }),
    );
    render(<GitReadiness />);
    await userEvent.click(await screen.findByRole("button", { name: "Install Git" }));

    // Hidden visibilitychange must not trigger a refresh.
    setVisibility("hidden");
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await flushMicrotasks();
    expect(transport.call).not.toHaveBeenCalled();

    // Visible focus starts one refresh; extra events while in flight do not start a second.
    setVisibility("visible");
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(transport.call).toHaveBeenCalledTimes(1));
    expect(screen.getByRole("button", { name: CHECK_FIX_LABEL })).toBeEnabled();
    act(() => {
      window.dispatchEvent(new Event("focus"));
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await flushMicrotasks();
    expect(transport.call).toHaveBeenCalledTimes(1);

    // Rejecting keeps the view, install link, shows alert, and allows retry on the next return.
    await act(async () => {
      rejectFirst?.(new Error("Refresh failed"));
    });
    expect(await screen.findByRole("alert")).toHaveTextContent("Refresh failed");
    expect(screen.getByRole("button", { name: "Install Git" })).toBeVisible();
    expect(screen.getByRole("button", { name: CHECK_FIX_LABEL })).toBeEnabled();

    transport.call.mockResolvedValueOnce(ready());
    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    await waitFor(() => expect(transport.call).toHaveBeenCalledTimes(2));
    expect(await screen.findByRole("status")).toHaveTextContent("Git is installed");
    expect(screen.queryByRole("alert")).toBeNull();
  });
});
