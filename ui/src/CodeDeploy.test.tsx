import "@testing-library/jest-dom/vitest";
import { Activity, Profiler } from "react";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CodeDeployPlan } from "./api";

const api = vi.hoisted(() => ({
  codeDeployPlan: vi.fn<() => Promise<CodeDeployPlan>>(),
  codeDeployRun: vi.fn<(command: string) => Promise<{ command: string; exit: number; output: string; cut: boolean }>>(),
  onCodeDeployRun: vi.fn<(cb: (chunk: { text: string }) => void) => Promise<() => void>>(() => Promise.resolve(() => {})),
  codeRunStop: vi.fn<() => Promise<boolean>>(),
}));

vi.mock("./api", () => api);

import { CodeDeploy, DEPLOY_NOTE, DEPLOY_OFF, LIVE_LOG_MAX_BYTES, notifyDeployPlanChanged } from "./CodeDeploy";

function plan(over: Partial<CodeDeployPlan> = {}): CodeDeployPlan {
  return {
    deployEnabled: true,
    command: "npm run deploy -- --env staging",
    blocked: null,
    ...over,
  };
}

describe("Code tab → Deploy", () => {
  beforeEach(() => {
    api.codeDeployPlan.mockReset();
    api.codeDeployRun.mockReset();
    api.codeRunStop.mockReset();
    api.codeRunStop.mockResolvedValue(true);
    api.codeDeployPlan.mockResolvedValue(plan());
    api.codeDeployRun.mockResolvedValue({
      command: "npm run deploy -- --env staging",
      exit: 0,
      output: "token=[redacted]\ndone\n",
      cut: false,
    });
  });

  it("is off by default: the button is disabled and the note says where to turn it on", async () => {
    api.codeDeployPlan.mockResolvedValue(plan({ deployEnabled: false, command: "", blocked: DEPLOY_OFF }));
    render(<CodeDeploy />);
    expect(await screen.findByText(DEPLOY_OFF)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Deploy" })).toBeDisabled();
  });

  it("runs the deploy command on the click, with no confirm card", async () => {
    const done = vi.fn();
    render(<CodeDeploy onDeployed={done} />);
    expect(await screen.findByText(new RegExp(`^${DEPLOY_NOTE}`))).toBeInTheDocument();
    expect(DEPLOY_NOTE).toBe("Deploy runs this project's command when you click it, with no confirm.");
    await userEvent.click(await screen.findByRole("button", { name: "Deploy" }));
    expect(await screen.findByText("Deploy finished.")).toBeInTheDocument();
    expect(api.codeDeployRun.mock.calls).toEqual([["npm run deploy -- --env staging"]]);
    expect(screen.getByLabelText("Deploy output")).toHaveTextContent("token=[redacted]");
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("a new command runs on its first click, and so does the next", async () => {
    render(<CodeDeploy />);
    for (let i = 1; i <= 2; i++) {
      await userEvent.click(await screen.findByRole("button", { name: "Deploy" }));
      await waitFor(() => expect(api.codeDeployRun).toHaveBeenCalledTimes(i));
      expect(await screen.findByRole("button", { name: "Deploy" })).toBeEnabled();
    }
  });

  it("a failed deploy shows its exit code", async () => {
    api.codeDeployRun.mockResolvedValue({ command: "x", exit: 3, output: "boom\n", cut: false });
    render(<CodeDeploy />);
    await userEvent.click(await screen.findByRole("button", { name: "Deploy" }));
    expect(await screen.findByText("Deploy exited with 3.")).toBeInTheDocument();
  });

  /** The section as the app holds it: mounted once, hidden while another tab shows. */
  function Tab({ shown }: { shown: boolean }) {
    return (
      <Activity mode={shown ? "visible" : "hidden"}>
        <CodeDeploy />
      </Activity>
    );
  }

  it("coming back runs the command changed in Settings", async () => {
    const view = render(<Tab shown />);
    expect(await screen.findByRole("button", { name: "Deploy" })).toBeEnabled();
    api.codeDeployPlan.mockResolvedValue(plan({ command: "npm run deploy -- --env production" }));
    view.rerender(<Tab shown={false} />);
    view.rerender(<Tab shown />);
    await waitFor(() => expect(api.codeDeployPlan).toHaveBeenCalledTimes(2));
    await act(() => new Promise<void>((done) => setTimeout(done, 0)));
    await userEvent.click(screen.getByRole("button", { name: "Deploy" }));
    await waitFor(() => expect(api.codeDeployRun).toHaveBeenCalledTimes(1));
    expect(api.codeDeployRun).toHaveBeenCalledWith("npm run deploy -- --env production");
  });

  it("coming back after deploy was turned off disables the button", async () => {
    const view = render(<Tab shown />);
    expect(await screen.findByRole("button", { name: "Deploy" })).toBeEnabled();
    api.codeDeployPlan.mockResolvedValue(plan({ deployEnabled: false, command: "", blocked: DEPLOY_OFF }));
    view.rerender(<Tab shown={false} />);
    view.rerender(<Tab shown />);
    await waitFor(() => expect(screen.getByRole("button", { name: "Deploy" })).toBeDisabled());
    expect(screen.getByText(DEPLOY_OFF)).toBeInTheDocument();
    expect(api.codeDeployRun).not.toHaveBeenCalled();
  });

  it("a running deploy shows Stop beside it, and Stop ends the run", async () => {
    let finish: (result: { command: string; exit: number; output: string; cut: boolean }) => void = () => {};
    api.codeDeployRun.mockImplementationOnce(() => new Promise((done) => (finish = done)));
    render(<CodeDeploy />);
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    await userEvent.click(await screen.findByRole("button", { name: "Deploy" }));
    const running = await screen.findByRole("button", { name: "Deploying…" });
    expect(running).toBeDisabled();
    const stop = screen.getByRole("button", { name: "Stop" });
    expect(running.nextElementSibling).toBe(stop);
    await userEvent.click(stop);
    expect(api.codeRunStop).toHaveBeenCalledTimes(1);
    expect(api.codeRunStop).toHaveBeenCalledWith();
    await act(async () => finish({ command: "npm run deploy -- --env staging", exit: -1, output: "uploading\n", cut: false }));
    expect(await screen.findByText("Deploy stopped.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    const output = screen.getByRole("region", { name: "Deploy output" });
    expect(output).toHaveAttribute("aria-live", "off");
    expect(output).toHaveTextContent("uploading");
    expect(output).toHaveAttribute("tabindex", "0");
  });

  it("says why a deploy could not be stopped", async () => {
    api.codeDeployRun.mockImplementationOnce(() => new Promise(() => {}));
    api.codeRunStop.mockRejectedValue("The run could not be stopped.");
    render(<CodeDeploy />);
    await userEvent.click(await screen.findByRole("button", { name: "Deploy" }));
    await userEvent.click(await screen.findByRole("button", { name: "Stop" }));
    expect(await screen.findByRole("status")).toHaveTextContent("The run could not be stopped.");
    expect(screen.getByRole("button", { name: "Stop" })).toBeEnabled();
  });

  /** Start a deploy whose answer the test gives by hand, and wait for its Stop button. */
  async function startHeldDeploy() {
    let finish: (result: { command: string; exit: number; output: string; cut: boolean }) => void = () => {};
    api.codeDeployRun.mockImplementationOnce(() => new Promise((done) => (finish = done)));
    await userEvent.click(await screen.findByRole("button", { name: "Deploy" }));
    const stop = await screen.findByRole("button", { name: "Stop" });
    return {
      stop,
      finish: (exit: number, output: string) =>
        act(async () => finish({ command: "npm run deploy -- --env staging", exit, output, cut: false })),
    };
  }

  function shown() {
    render(<CodeDeploy />);
  }

  it("a Stop that stopped nothing leaves the deploy's own exit code on screen", async () => {
    shown();
    // Nothing was running any more, or the kill itself failed.
    api.codeRunStop.mockResolvedValue(false);
    const run = await startHeldDeploy();
    await userEvent.click(run.stop);
    expect(api.codeRunStop).toHaveBeenCalledTimes(1);
    await run.finish(2, "upload failed\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Deploy exited with 2\.$/);
    expect(screen.getByRole("region", { name: "Deploy output" })).toHaveTextContent("upload failed");
  });

  it("a deploy that fails after an earlier one was stopped shows its own exit code", async () => {
    shown();
    const first = await startHeldDeploy();
    await userEvent.click(first.stop);
    await first.finish(-1, "uploading\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Deploy stopped\.$/);

    const second = await startHeldDeploy();
    await second.finish(1, "upload failed\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Deploy exited with 1\.$/);
    expect(api.codeRunStop).toHaveBeenCalledTimes(1);
  });

  it("a deploy that finishes just as Stop is pressed is reported as finished", async () => {
    shown();
    const run = await startHeldDeploy();
    await userEvent.click(run.stop);
    await run.finish(0, "done\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Deploy finished\.$/);
  });

  it("a second Stop that finds nothing left to stop does not undo the first", async () => {
    shown();
    const run = await startHeldDeploy();
    await userEvent.click(run.stop);
    // The deploy is on its way out: the desktop has nothing left to kill.
    api.codeRunStop.mockResolvedValueOnce(false);
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    api.codeRunStop.mockRejectedValueOnce("The run could not be stopped.");
    await userEvent.click(screen.getByRole("button", { name: "Stop" }));
    expect(api.codeRunStop).toHaveBeenCalledTimes(3);
    await run.finish(-1, "uploading\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Deploy stopped\.$/);
  });

  it("a Stop that failed does not label the deploy's later failure as stopped", async () => {
    shown();
    api.codeRunStop.mockRejectedValue("The run could not be stopped.");
    const run = await startHeldDeploy();
    await userEvent.click(run.stop);
    expect(await screen.findByRole("status")).toHaveTextContent(/^The run could not be stopped\.$/);
    await run.finish(1, "upload failed\n");
    expect(await screen.findByRole("status")).toHaveTextContent(/^Deploy exited with 1\.$/);
  });

  it("enables Deploy when Settings turns it on after mount or when the Code tab becomes shown again", async () => {
    api.codeDeployPlan.mockResolvedValue(plan({ deployEnabled: false, command: "", blocked: DEPLOY_OFF }));
    const view = render(<CodeDeploy shown={true} projectKey="/home/user/repo-a" />);
    const button = await screen.findByRole("button", { name: "Deploy" });
    expect(button).toBeDisabled();

    api.codeDeployPlan.mockResolvedValue(plan({ deployEnabled: true, command: "npm run deploy", blocked: null }));
    act(() => notifyDeployPlanChanged());
    await waitFor(() => expect(button).toBeEnabled());
    expect((button as HTMLButtonElement).disabled).toBe(false);

    // Turning off then re-showing the kept-mounted tab picks up the flip back to enabled too.
    api.codeDeployPlan.mockResolvedValue(plan({ deployEnabled: false, command: "", blocked: DEPLOY_OFF }));
    view.rerender(<CodeDeploy shown={false} projectKey="/home/user/repo-a" />);
    view.rerender(<CodeDeploy shown={true} projectKey="/home/user/repo-a" />);
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(true));

    api.codeDeployPlan.mockResolvedValue(plan({ deployEnabled: true, command: "npm run deploy", blocked: null }));
    view.rerender(<CodeDeploy shown={false} projectKey="/home/user/repo-a" />);
    view.rerender(<CodeDeploy shown={true} projectKey="/home/user/repo-a" />);
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
  });

  it("offers Try again on initial load failure and enables Deploy once reload succeeds", async () => {
    api.codeDeployPlan.mockRejectedValueOnce("Deploy config unreadable");
    render(<CodeDeploy />);
    expect(await screen.findByRole("status")).toHaveTextContent("Deploy config unreadable");
    const retry = screen.getByRole("button", { name: "Try again" });
    expect((screen.getByRole("button", { name: "Deploy" }) as HTMLButtonElement).disabled).toBe(true);

    api.codeDeployPlan.mockResolvedValueOnce(plan({ deployEnabled: true, command: "npm run deploy" }));
    await userEvent.click(retry);
    await waitFor(() =>
      expect((screen.getByRole("button", { name: "Deploy" }) as HTMLButtonElement).disabled).toBe(false),
    );
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  });

  it("refetches deploy state when projectKey switches projects", async () => {
    api.codeDeployPlan.mockResolvedValueOnce(plan({ deployEnabled: true, command: "npm run deploy" }));
    const view = render(<CodeDeploy shown={true} projectKey="/home/user/repo-a" />);
    const button = await screen.findByRole("button", { name: "Deploy" });
    expect((button as HTMLButtonElement).disabled).toBe(false);

    api.codeDeployPlan.mockResolvedValueOnce(plan({ deployEnabled: false, command: "", blocked: DEPLOY_OFF }));
    view.rerender(<CodeDeploy shown={true} projectKey="/home/user/repo-b" />);
    await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(true));
    expect(screen.getByText(DEPLOY_OFF)).toBeInTheDocument();
  });

  it("batches streamed chunks per animation frame, caps the live tail at ~200 KB, and shows full output at the end", async () => {
    let emit: (chunk: { text: string }) => void = () => {};
    api.onCodeDeployRun.mockImplementationOnce(async (cb) => {
      emit = cb;
      return () => {};
    });
    let finish: (result: { command: string; exit: number; output: string; cut: boolean }) => void = () => {};
    api.codeDeployRun.mockImplementationOnce(() => new Promise((done) => (finish = done)));

    const rafQueue: FrameRequestCallback[] = [];
    const rafSpy = vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      rafQueue.push(cb);
      return rafQueue.length;
    });
    const cancelSpy = vi.spyOn(window, "cancelAnimationFrame").mockImplementation(() => {});

    try {
      let renders = 0;
      render(
        <Profiler id="deploy" onRender={() => { renders += 1; }}>
          <CodeDeploy />
        </Profiler>,
      );
      await userEvent.click(await screen.findByRole("button", { name: "Deploy" }));
      await screen.findByRole("button", { name: "Stop" });
      const beforeChunks = renders;

      // Emit 40 chunks totaling >240 KB within a single animation frame.
      const chunkText = "A".repeat(6_000) + "\n";
      act(() => {
        for (let i = 0; i < 40; i++) {
          emit({ text: `${String(i).padStart(2, "0")}:${chunkText}` });
        }
      });
      // Batched: no intermediate render happened before requestAnimationFrame flushed.
      expect(renders).toBe(beforeChunks);
      expect(rafQueue.length).toBe(1);

      act(() => {
        const frame = rafQueue.shift();
        frame?.(16);
      });
      // One React render for all 40 chunks.
      expect(renders).toBe(beforeChunks + 1);

      const liveOutput = screen.getByRole("region", { name: "Deploy output" });
      expect(screen.queryByRole("log")).toBeNull();
      expect(liveOutput).toHaveAttribute("aria-live", "off");
      expect(liveOutput.textContent!.length).toBeLessThanOrEqual(LIVE_LOG_MAX_BYTES);
      expect(liveOutput.textContent).toContain("39:");

      const fullOutput = "START-MARKER\n" + "B".repeat(250_000) + "\nEND-MARKER";
      await act(async () => finish({ command: "npm run deploy -- --env staging", exit: 0, output: fullOutput, cut: false }));
      expect(await screen.findByText("Deploy finished.")).toBeInTheDocument();
      expect(screen.getByRole("region", { name: "Deploy output" }).textContent).toBe(fullOutput);

      await userEvent.click(screen.getByRole("button", { name: "Clear" }));
      expect(screen.queryByRole("region", { name: "Deploy output" })).toBeNull();
    } finally {
      rafSpy.mockRestore();
      cancelSpy.mockRestore();
    }
  });
});
