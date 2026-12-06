# Windows Store MSIX Packaging (Smart App Control Path)

Nyx Agent ships an unsigned Microsoft Store package (`Nyx-Agent-<ver>-x64.msix`)
alongside the direct NSIS installer (`Nyx-Agent-Setup-<ver>.exe`).
Microsoft Store signs the `.msix` package during Store ingestion, allowing
Windows 11 users with **Smart App Control** enabled to install and run Nyx Agent
without purchasing a code-signing certificate or using an external signing service.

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
