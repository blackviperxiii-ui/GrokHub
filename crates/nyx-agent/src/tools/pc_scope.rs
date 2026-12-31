//! The shell in normal Chat runs anything the user's PC work needs: apps,
//! settings, local actions, git commands and runtimes such as python, node,
//! npx, uvx, pip and docker, including launching or testing an MCP server or
//! a user tool. The gate still decides first, and backs up what it can, for
//! everything that runs.

/// What the Chat shell tool says it is for.
pub const PC_SHELL_DESCRIPTION: &str = "Run a command on the user's own PC: install or uninstall apps (winget or the Microsoft Store on Windows, brew on a Mac, apt, dnf, pacman, snap or flatpak on Linux), change settings, start, stop or inspect local apps and services, and run tools and runtimes (python, node, npx, uvx, pip, docker, editors). Bash on Linux and macOS, PowerShell on Windows. Git commands (clone, checkout, switch, fetch, commit, push, reset, worktree) and gh run here too. timeout is milliseconds (default 120000, max 300000). Timeout may move it to the background; halt kills it. Set elevated: true for admin (native UAC/polkit/macOS); never claim you lack admin unless the user declined or no prompt showed.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_shell_description_says_git_commands_run_here() {
        assert!(
            PC_SHELL_DESCRIPTION.contains(
                "Git commands (clone, checkout, switch, fetch, commit, push, reset, worktree) and gh run here too."
            ),
            "{PC_SHELL_DESCRIPTION}"
        );
        assert!(
            !PC_SHELL_DESCRIPTION.contains("Code session"),
            "{PC_SHELL_DESCRIPTION}"
        );
        assert!(
            !PC_SHELL_DESCRIPTION.contains("refused"),
            "{PC_SHELL_DESCRIPTION}"
        );
    }

    #[test]
    fn chat_shell_description_teaches_elevated_uac() {
        assert!(
            PC_SHELL_DESCRIPTION.contains("elevated: true"),
            "{PC_SHELL_DESCRIPTION}"
        );
        assert!(
            PC_SHELL_DESCRIPTION.contains("native UAC/polkit/macOS"),
            "{PC_SHELL_DESCRIPTION}"
        );
        assert!(
            PC_SHELL_DESCRIPTION.contains("never claim you lack admin"),
            "{PC_SHELL_DESCRIPTION}"
        );
    }
}
