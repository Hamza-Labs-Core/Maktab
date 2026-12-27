# Desktop distribution

The manual workflow packages one application on all three platforms from main after environment approval. The pull request job renders the six-app registration matrix without release credentials. Hub is independent and never owns document types or protocols. Set MAKTAB_PROTOCOL_OWNER to one installed host for the distribution. Keep user defaults and offer re-registration when that host is removed. Keep OAuth on loopback or Device Code.

## Infrastructure required before release

Provision clean ephemeral desktop-signing runners behind the desktop-release environment. The workflow expects a release engineering tool named maktab-release on these runners. This repository does not contain that tool or production identities. Its required operations are:

* stage verifies the signed immutable release manifest, expected publisher, platform, connected feature, binary digests, approved regional endpoints, previous ring evidence, signed-out startup and native tests against the exact revision. It provides an empty-of-secrets payload directory with the host executable and icons or Hub assets, and a macOS provisioning profile where applicable. Reject missing or stale evidence. See [rollout](../crates/maktab-desktop/ROLLOUT.md).
* sign-msix and sign-sparkle use external signing infrastructure. Supply MSIX_PUBLISHER, MAKTAB_TEAM, MAKTAB_PUBLIC_KEY and region-approved MAKTAB_FEED in environment configuration. Provision DEVELOPER_ID, the maktab notary profile and FLATPAK_SIGNER on their respective runners. Keep private keys outside the repository and build artifacts.
* verify-and-archive verifies publisher continuity, timestamp, entitlement group, notarization, Sparkle signature or signed repository metadata, signs the update manifest and archives binaries and sanitized evidence. Distribution requires a separate promotion approval.

Windows hosts must enumerate typed file activations and enforce user-only pipes and Credential Manager limits. macOS hosts handle individual Finder grants. Linux hosts use Documents, OpenURI and Secret portals. The current Hub process transport expects administrator-managed launchers at the fixed paths in launcher.rs. MSIX and Flatpak alone do not provide those paths. Provision signed platform activation bridges and verify peer identity, sandbox grants and denial handling before enabling those channels. Do not expose host filesystem access or a shell to Flatpak. Until provisioned, missing integrations report unavailable.

## Upgrade verification

Verify signed manifest and compatible schema before stopping the worker. Quiesce writers and create a consistent SQLite backup including pending sealed edits. Restart with the new reader, test pending replay, and reject a modified package. Roll back by disabling integration and reopening with a compatible reader. Never delete the mirror or downgrade its schema. Verify app launch, file defaults, signed-out isolation and pending recovery after Hub removal. Run the single-app, siblings and Hub combinations and retain hashes, startup samples and rollback evidence. No update polling on signed-out startup.
