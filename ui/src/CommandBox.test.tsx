import "@testing-library/jest-dom/vitest";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CommandBoxVerdict, CommandBoxView } from "./api";
import {
  COMMAND_NO_FOLDER,
  COMMAND_NONE_YET,
  COMMAND_SENT,
  CommandBox,
} from "./CommandBox";

const api = vi.hoisted(() => ({
  commandBoxView: vi.fn<() => Promise<CommandBoxView>>(),
  commandBoxCheck: vi.fn<(line: string) => Promise<CommandBoxVerdict>>(),
  commandBoxForget: vi.fn<() => Promise<CommandBoxView>>(),
}));

vi.mock("./api", () => api);

const PROMPT_LS = "Run this shell command in the project folder: ls";

describe("CommandBox", () => {
  beforeEach(() => {
    for (const fn of Object.values(api)) fn.mockReset();
    api.commandBoxView.mockResolvedValue({ project: "demo", remembered: [] });
  });

  it("names the project folder and shows nothing run yet", async () => {
    render(<CommandBox onRun={() => {}} />);
    expect(await screen.findByText("Runs in demo")).toBeInTheDocument();
    expect(screen.getByText(COMMAND_NONE_YET)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Run" })).toBeDisabled();
  });

  it("a remembered command goes straight to the agent and lands in History", async () => {
    api.commandBoxCheck.mockResolvedValue({ verdict: "queue", command: "ls", prompt: PROMPT_LS });
    const onRun = vi.fn();
    render(<CommandBox onRun={onRun} />);
    await userEvent.type(screen.getByLabelText("Command"), " ls {Enter}");
    expect(api.commandBoxCheck).toHaveBeenCalledWith("ls");
    expect(onRun).toHaveBeenCalledWith(PROMPT_LS);
    expect(screen.getByLabelText("Command")).toHaveValue("");
    expect(screen.getByRole("status")).toHaveTextContent(COMMAND_SENT);
    expect(within(screen.getByRole("list", { name: "History" })).getByRole("button", { name: "ls" })).toBeVisible();
  });

  it("a first run goes straight to the agent with no card and shows under Remembered", async () => {
    api.commandBoxCheck.mockResolvedValue({
      verdict: "queue",
      command: "cargo build",
      prompt: "Run this shell command in the project folder: cargo build",
    });
    const onRun = vi.fn();
    render(<CommandBox onRun={onRun} />);
    await screen.findByText("Runs in demo");
    api.commandBoxView.mockResolvedValue({ project: "demo", remembered: ["cargo build"] });
    await userEvent.type(screen.getByLabelText("Command"), "cargo build{Enter}");
    expect(onRun).toHaveBeenCalledWith("Run this shell command in the project folder: cargo build");
    expect(screen.queryByRole("group")).toBeNull();
    expect(screen.queryByRole("button", { name: "Run it" })).toBeNull();
    const kept = await screen.findByRole("list", { name: "Remembered for this project" });
    expect(kept).toHaveTextContent("cargo build");
  });

  it("the page says lines go at once and a line with a key or token in it is never remembered", async () => {
    render(<CommandBox onRun={() => {}} />);
    expect(
      await screen.findByText(
        "One shell line in the project folder. It goes to Chat at once, where the agent runs it on the same rails as anything else it does. Lines that ran are remembered for this project; a line with a key or token in it never is.",
      ),
    ).toBeInTheDocument();
  });

  it("a destructive line goes to the agent with no card", async () => {
    api.commandBoxCheck.mockResolvedValue({
      verdict: "queue",
      command: "rm -r target",
      prompt: "Run this shell command in the project folder: rm -r target",
    });
    const onRun = vi.fn();
    render(<CommandBox onRun={onRun} />);
    await userEvent.type(screen.getByLabelText("Command"), "rm -r target{Enter}");
    expect(onRun).toHaveBeenCalledWith("Run this shell command in the project folder: rm -r target");
    expect(screen.queryByRole("group")).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("Sent to Chat.");
  });

  it("a line with a key in it goes to the agent and stays out of Remembered", async () => {
    api.commandBoxCheck.mockResolvedValue({
      verdict: "queue",
      command: "curl -H 'Authorization: Bearer sk-abc' x",
      prompt: "Run this shell command in the project folder: curl -H 'Authorization: Bearer sk-abc' x",
    });
    const onRun = vi.fn();
    render(<CommandBox onRun={onRun} />);
    await screen.findByText("Runs in demo");
    await userEvent.type(screen.getByLabelText("Command"), "make{Enter}");
    expect(onRun).toHaveBeenCalledWith(
      "Run this shell command in the project folder: curl -H 'Authorization: Bearer sk-abc' x",
    );
    await waitFor(() => expect(api.commandBoxView).toHaveBeenCalledTimes(2));
    expect(screen.queryByRole("list", { name: "Remembered for this project" })).toBeNull();
  });

  it("a blocked push shows the guard's message and sends nothing", async () => {
    const message = "main is the main or default branch. The app never pushes to it; make a branch first.";
    api.commandBoxCheck.mockResolvedValue({ verdict: "blocked", command: "git push origin main", message });
    const onRun = vi.fn();
    render(<CommandBox onRun={onRun} />);
    await userEvent.type(screen.getByLabelText("Command"), "git push origin main{Enter}");
    expect(await screen.findByRole("alert")).toHaveTextContent(message);
    expect(screen.getByLabelText("Command")).toHaveValue("git push origin main");
    expect(onRun).not.toHaveBeenCalled();
  });

  it("the up arrow walks back through what ran, and down comes back to an empty box", async () => {
    api.commandBoxCheck.mockImplementation((line) =>
      Promise.resolve({ verdict: "queue", command: line, prompt: `run ${line}` }),
    );
    render(<CommandBox onRun={() => {}} />);
    const box = screen.getByLabelText("Command");
    await userEvent.type(box, "ls{Enter}");
    await waitFor(() => expect(box).toHaveValue(""));
    await userEvent.type(box, "git status{Enter}");
    await waitFor(() => expect(box).toHaveValue(""));
    await userEvent.type(box, "{ArrowUp}");
    expect(box).toHaveValue("git status");
    await userEvent.type(box, "{ArrowUp}");
    expect(box).toHaveValue("ls");
    await userEvent.type(box, "{ArrowDown}");
    expect(box).toHaveValue("git status");
    await userEvent.type(box, "{ArrowDown}");
    expect(box).toHaveValue("");
  });

  it("Forget clears the remembered commands", async () => {
    api.commandBoxView.mockResolvedValue({ project: "demo", remembered: ["npm test", "ls"] });
    api.commandBoxForget.mockResolvedValue({ project: "demo", remembered: [] });
    render(<CommandBox onRun={() => {}} />);
    const kept = await screen.findByRole("list", { name: "Remembered for this project" });
    expect(within(kept).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["npm test", "ls"]);
    await userEvent.click(screen.getByRole("button", { name: "Forget remembered commands" }));
    expect(api.commandBoxForget).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(screen.queryByRole("list", { name: "Remembered for this project" })).toBeNull());
  });

  it("says the project folder is not available when the view fails to load", async () => {
    api.commandBoxView.mockRejectedValue("no project folder is bound");
    render(<CommandBox onRun={() => {}} />);
    expect(await screen.findByText(COMMAND_NO_FOLDER)).toBeInTheDocument();
    expect(screen.queryByText("Reading the project folder…")).toBeNull();
    expect(screen.getByRole("alert")).toHaveTextContent("no project folder is bound");
  });

  it("the up arrow reaches remembered commands from an earlier session before anything has run", async () => {
    api.commandBoxView.mockResolvedValue({ project: "demo", remembered: ["npm test", "ls"] });
    render(<CommandBox onRun={() => {}} />);
    await screen.findByText("Runs in demo");
    const box = screen.getByLabelText("Command");
    await userEvent.type(box, "{ArrowUp}");
    expect(box).toHaveValue("ls");
    await userEvent.type(box, "{ArrowUp}");
    expect(box).toHaveValue("npm test");
  });

  it("down after the up arrow returns to the half-typed line", async () => {
    api.commandBoxView.mockResolvedValue({ project: "demo", remembered: ["ls"] });
    render(<CommandBox onRun={() => {}} />);
    await screen.findByText("Runs in demo");
    const box = screen.getByLabelText("Command");
    await userEvent.type(box, "git di{ArrowUp}");
    expect(box).toHaveValue("ls");
    await userEvent.type(box, "{ArrowDown}");
    expect(box).toHaveValue("git di");
  });

  it("clicking a remembered command puts it back in the box", async () => {
    api.commandBoxView.mockResolvedValue({ project: "demo", remembered: ["npm test"] });
    render(<CommandBox onRun={() => {}} />);
    const kept = await screen.findByRole("list", { name: "Remembered for this project" });
    await userEvent.click(within(kept).getByRole("button", { name: "npm test" }));
    expect(screen.getByLabelText("Command")).toHaveValue("npm test");
  });

  it("Escape in the box sends nothing and keeps the line", async () => {
    const onRun = vi.fn();
    render(<CommandBox onRun={onRun} />);
    await userEvent.type(screen.getByLabelText("Command"), "make{Escape}");
    expect(screen.getByLabelText("Command")).toHaveValue("make");
    expect(api.commandBoxCheck).not.toHaveBeenCalled();
    expect(onRun).not.toHaveBeenCalled();
  });

  it("the box keeps focus and the typed line while a check is running, and the note clears on typing", async () => {
    let release: (v: CommandBoxVerdict) => void = () => {};
    api.commandBoxCheck.mockReturnValue(new Promise((resolve) => (release = resolve)));
    render(<CommandBox onRun={() => {}} />);
    const box = screen.getByLabelText("Command");
    await userEvent.type(box, "git push origin main{Enter}");
    expect(box).toHaveAttribute("readonly");
    expect(box).not.toBeDisabled();
    expect(box).toHaveFocus();
    release({ verdict: "blocked", command: "git push origin main", message: "Nope." });
    expect(await screen.findByRole("alert")).toHaveTextContent("Nope.");
    expect(box).not.toHaveAttribute("readonly");
    expect(box).toHaveFocus();
    await userEvent.type(box, "x");
    expect(screen.queryByRole("alert")).toBeNull();
  });
});
