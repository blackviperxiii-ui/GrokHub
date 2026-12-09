# Windows Store MSIX Packaging (Smart App Control Path)

Nyx Agent ships an unsigned Microsoft Store package (`Nyx-Agent-<ver>-x64.msix`)
alongside the direct NSIS installer (`Nyx-Agent-Setup-<ver>.exe`).
The NSIS installer and the app/hub binaries inside it are Authenticode-signed in
CI with Azure Artifact Signing when the release workflow's Azure OIDC repo
variables are set. The `.msix` itself stays unsigned here: Microsoft Store signs
the package during Store ingestion, which is the Smart App Control path for
Store installs.

## User does once (Partner Center setup)

1. Register an **Individual developer** account in
   [Microsoft Partner Center](https://partner.microsoft.com/dashboard) (free).
2. Create a Store app submission and reserve the app name **`Nyx Agent`**.
3. From Partner Center -> **Product Identity**, note your assigned:
   - `Identity Name` (for example `NyxAgent` or your Store-assigned package ID)
   - `Identity Publisher` (`CN=...`)
   - `PublisherDisplayName`
4. Update the three literal placeholders in
   [`AppxManifest.xml.template`](./AppxManifest.xml.template) (or update the
   staged `AppxManifest.xml` before running `makeappx`):
   - `Identity Name` = `NyxAgent` (or your reserved Store Package Identity Name)
   - `Identity Publisher` = `CN=REPLACE_WITH_PARTNER_CENTER_PUBLISHER`
   - `PublisherDisplayName` = `REPLACE_WITH_PARTNER_CENTER_PUBLISHER_DISPLAY_NAME`
5. For any release, download `Nyx-Agent-<ver>-x64.msix` from GitHub Releases,
   verify its SHA-256 against `SHA256SUMS` / `SHA256SUMS.minisig` with
   `packaging/minisign.pub`, and upload the `.msix` to Partner Center. Microsoft
   Store signs the package on ingestion.
