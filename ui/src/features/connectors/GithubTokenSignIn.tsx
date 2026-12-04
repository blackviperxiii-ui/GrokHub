import { useState } from "react";
import { PRODUCT_NAME } from "../../brand";
import { openExternal } from "../../external";

/** GitHub's token page with the name and the scopes the GitHub connector
 * needs filled in, so making a token is one tap and one click on GitHub. */
export const GITHUB_TOKEN_URL = `https://github.com/settings/tokens/new?description=${encodeURIComponent(PRODUCT_NAME)}&scopes=repo,read:org`;

export const GITHUB_TOKEN_NOTE =
  "GitHub signs in with a token. Create one (the name and scopes are filled in), paste it here and connect. It's saved in your keyring, never in a file.";

/** The GitHub row's way in: Create token opens GitHub with the scopes
 * filled in, then the pasted token is saved and the row connects. The token
 * leaves this component's state as soon as it is sent. */
export function GithubTokenSignIn({
  name,
  busy,
  onConnect,
  onError,
}: {
  name: string;
  busy: boolean;
  onConnect: (token: string) => void;
  onError: (err: unknown) => void;
}) {
  const [token, setToken] = useState("");

  return (
    <div className="github-token-signin">
      <p className="note">{GITHUB_TOKEN_NOTE}</p>
      <form
        className="card-buttons"
        aria-label={`${name} token sign-in`}
        onSubmit={(e) => {
          e.preventDefault();
          const sent = token;
          setToken("");
          onConnect(sent);
        }}
      >
        <button type="button" disabled={busy} onClick={() => void openExternal(GITHUB_TOKEN_URL).catch(onError)}>
          Create token
        </button>
        <input
          type="password"
          autoComplete="off"
          spellCheck={false}
          aria-label="Paste a GitHub token to connect"
          placeholder="Personal access token"
          value={token}
          onChange={(e) => setToken(e.target.value)}
        />
        <button type="submit" disabled={busy || !token.trim()}>
          Save and connect
        </button>
      </form>
    </div>
  );
}
