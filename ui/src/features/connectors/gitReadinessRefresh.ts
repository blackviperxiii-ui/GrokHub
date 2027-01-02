import type { GithubReadiness } from "../../api";
import { call } from "../../transport";

/** Run a fresh read-only Git readiness check without writing local Git settings. */
export function refreshGithubReadiness(): Promise<GithubReadiness> {
  return call<GithubReadiness>("get_github_readiness", { refresh: true });
}
