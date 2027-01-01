import "@testing-library/jest-dom/vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { GithubReadiness } from "../../api";

const api = vi.hoisted(() => ({
  getGithubReadiness: vi.fn<() => Promise<GithubReadiness>>(),
  ensureGithubReadiness: vi.fn<() => Promise<GithubReadiness>>(),
}));

const transport = vi.hoisted(() => ({
  subscribe: vi.fn(),
}));

const external = vi.hoisted(() => ({
  openExternal: vi.fn(() => Promise.resolve()),
}));

vi.mock("../../api", () => api);
vi.mock("../../transport", () => transport);
vi.mock("../../external", () => external);

import { CHANGED_EVENT, CHECK_FIX_LABEL, CHECKING_LABEL, GitReadiness } from "./GitReadiness";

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

describe("GitReadiness", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    transport.subscribe.mockReset();
    external.openExternal.mockReset();
    transport.subscribe.mockResolvedValue(() => {});
    api.getGithubReadiness.mockResolvedValue(ready());
    api.ensureGithubReadiness.mockResolvedValue(ready());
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
    api.getGithubReadiness.mockResolvedValue({
      ...ready(),
      state: "missing",
      summary: "Git and GitHub CLI aren't installed. Install both, then check again.",
      git: { state: "missing", message: "Git isn't installed. Install Git, then check again." },
      gh: {
        state: "missing",
        message: "GitHub CLI isn't installed. Install it to push and open pull requests, then check again.",
      },
    });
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
});
