# Validation worker policy: Enterprise GCC

This is the template for a dedicated customer deployment. Set `home_region` to the customer's approved region before use; one deployment serves exactly one region. Unverified hosting (Fly.io GCC, AWS Bahrain or UAE) is not an approved target.

These files are the reviewed policy for the upload validation worker (S04-05). They are
configuration only. Nothing here deploys anything, and no secret value appears in them:
keys and credentials are referenced by name and resolved inside the customer's approved in-country environment.

| File | What it fixes |
| --- | --- |
| `sandbox-policy.toml` | What one validation job may do and how much it may use. |
| `kms-policy.toml` | Which keys the worker and the audit checkpointer may use, by name. |
| `worm-policy.toml` | Where signed audit checkpoints are archived and for how long. |

## Rules that do not change per deployment

- A job runs with no network, no credentials, no inherited sockets, no writable
  persistent mount, no privilege change and no shell. Its runtime is read-only and its
  system calls are restricted. Any violation kills the whole job.
- The scanner is offline and runs in the same region as the file. No file is sent to a
  scanner, parser or log sink outside its home region.
- Only a complete scan and a complete validation inside every limit publishes a file.
  A crash, a truncated result or an incomplete scan never does.
- Vault objects never reach this worker.
- Scanner text, child stderr and dump files are dropped. Logs carry codes and opaque
  identifiers only.
- Audit checkpoints are signed by a dedicated key in the customer's in-country HSM and copied to
  write-once storage that the database administrators cannot change.

The numbers in `sandbox-policy.toml` are the service budget. Each engine also applies its
own stricter pinned limits from `maktab_protocol::upload::Engine::limits`. A test in
`crates/maktab-server/tests/quarantine.rs` fails when these files and the code disagree.
