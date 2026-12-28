import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

const api = vi.hoisted(() => ({
  chatProjectFiles: vi.fn<(conversationId: string, query?: string) => Promise<string[]>>(),
}));

vi.mock("../projects/api", () => ({
  chatProjectFiles: api.chatProjectFiles,
}));

import { ProjectFilePicker } from "./ProjectFilePicker";

describe("ProjectFilePicker", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    api.chatProjectFiles.mockResolvedValue(["src/App.tsx", "src/Chat.tsx", "README.md"]);
  });

  it("opens on click, filters project files, and inserts the chosen relative path", async () => {
    const onPick = vi.fn();
    render(<ProjectFilePicker conversationId="chat-1" busy={false} onPick={onPick} />);

    await userEvent.click(screen.getByRole("button", { name: "Pick a project file" }));
    expect(api.chatProjectFiles).toHaveBeenCalledWith("chat-1", "");
    expect(await screen.findByRole("option", { name: "src/App.tsx" })).toBeVisible();

    api.chatProjectFiles.mockResolvedValue(["src/Chat.tsx"]);
    await userEvent.type(screen.getByLabelText("Filter project files"), "Chat");
    await waitFor(() => expect(api.chatProjectFiles).toHaveBeenCalledWith("chat-1", "Chat"));
    const opt = await screen.findByRole("option", { name: "src/Chat.tsx" });
    await userEvent.click(opt);

    expect(onPick).toHaveBeenCalledWith("src/Chat.tsx");
    expect(screen.queryByRole("listbox", { name: "Project files" })).not.toBeInTheDocument();
  });

  it("supports keyboard navigation with ArrowDown, Enter, and Escape", async () => {
    const onPick = vi.fn();
    render(<ProjectFilePicker conversationId="chat-1" busy={false} onPick={onPick} />);

    await userEvent.click(screen.getByRole("button", { name: "Pick a project file" }));
    await screen.findByRole("option", { name: "src/App.tsx" });
    await userEvent.keyboard("{ArrowDown}{Enter}");
    expect(onPick).toHaveBeenCalledWith("src/Chat.tsx");

    await userEvent.click(screen.getByRole("button", { name: "Pick a project file" }));
    await screen.findByRole("option", { name: "src/App.tsx" });
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("listbox", { name: "Project files" })).not.toBeInTheDocument();
  });
});
