# Hub update channels

The desktop release workflow currently packages MSIX, Sparkle ZIP and Flatpak.
These builds leave updates to the installation source. The Sparkle appcast host
and public key in the packaging workflow do not establish a Kit release feed.

For a Kit-managed distribution, set MAKTAB_HUB_UPDATE_KEY_HEX at compile time
to the dedicated release signer's 32-byte Ed25519 **public** key in hex.
Kit defaults to the release.json asset on the latest Hamza-Labs-Core/Maktab
GitHub release. For a region-specific channel set MAKTAB_HUB_UPDATE_FEED to
the full HTTPS JSON URL and include explicit approved asset URLs in the
signed manifest. Never put credentials in URLs. Match the Hub crate version
to the published semver before building.

Use Kit's default per-user install directory for maktab-desktop-hub with a
Kit ownership marker or manifest. Publish a Kit-compatible setup executable
on Windows and a tar.gz with maktab-desktop-hub at its root on Linux and
macOS. Native store packages cannot be passed to this installer.

The Hub registers for peer requests at launch. Automatic checks wait for a
connected account and use Kit's retry schedule. Unknown network cost (including
macOS) permits feed checks and pauses downloads until a manual check.
The preference lives beside the managed install directory and survives swaps.
Set MAKTAB_LOG_DIR for desktop tracing. Kit also records fixed diagnostic
categories in update.log under its per-user staging directory.
