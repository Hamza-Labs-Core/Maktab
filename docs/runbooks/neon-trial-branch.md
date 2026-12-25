# Try the server on a separate, empty Neon branch

This tries `maktab-server` on a new branch of the existing Neon project, in a new empty database. It never connects to, changes or deletes the branch `production`. Nothing is deployed: the server runs on your own computer.

**Rules**

- Confirm each `neon` command before it runs. Run one step at a time and stop when a result differs from the one described.
- Every command names the project and the branch. **Neon's CLI takes an empty name as "not given": it then uses the default branch, which is `production`, and deletes without asking.** So every command here stops on an empty name (`${BRANCH:?}`), and every command that creates, changes or deletes a branch, or something on it, first runs a check. `trial` accepts the two trial names only and refuses the default branch. Step 3 uses `trial_name`, which checks the name only, because the branch does not exist yet. Do not shorten the commands.
- Use one Git Bash window for steps 1 to 9. Names and passwords live only in that window. In a new window, start again with step 1.
- Replace what stands in `<angle brackets>`. Never type or paste a password or an address with a password: the commands fetch and make them without showing them, so none ends up in the shell history or in a command line.

**You need** the Neon CLI 9.23.0 or later (`neon --version`), already signed in; Docker; `gh`; `openssl`; `curl`.

Commands follow the Neon documentation of 24 December 2026 and the source of CLI 9.23.0: [branches](https://neon.com/docs/cli/branches), [databases](https://neon.com/docs/cli/databases), [roles](https://neon.com/docs/cli/roles), [connection-string](https://neon.com/docs/cli/connection-string), [schema-only branches](https://neon.com/docs/guides/branching-schema-only). They have not been run against Neon yet.

## What it costs

From [Neon's prices](https://neon.com/docs/introduction/plans), read on 24 December 2026:

| | Free | Launch | Scale |
|---|---|---|---|
| Compute | 100 CU-hours per project included | $0.106 per CU-hour | $0.222 per CU-hour |
| Storage | 1 GB per project included | $0.35 per GB-month | $0.35 per GB-month |
| Branches included | 10 | 10 | 25 |
| Each branch above that | not possible | $1.50 per month, by the hour | $1.50 per month, by the hour |
| Root branches | 3 at most | 5 at most | 25 at most |

There is no monthly minimum. The trial branch is a root branch. The database is almost empty, so compute is the cost: a trial that keeps 1 CU awake for 3 hours is 3 CU-hours, about $0.32 on Launch. On Free it uses up part of the hours that the whole project shares, `production` included.

What costs money afterwards is a forgotten branch or something that keeps it awake:

- The trial branch gets an expiry date in step 3, after which Neon deletes it by itself.
- Stop the server when you pause (`docker rm -f maktab-trial`), and point nothing at `/readyz` regularly. A compute that nobody uses sleeps after 5 minutes.
- Do step 10 on the same day, also if a step failed.

## 1. Set the names

```bash
PROJECT='<neon-project-id>'
BRANCH='maktab-server-trial'
DB='maktab_trial'

# trial_name <branch>: fails unless this is one of the two trial names.
trial_name() {
  case "${1:-}" in
    maktab-server-trial | maktab-server-trial-copy) ;;
    *) echo "STOP: '${1:-}' is not a trial branch"; return 1 ;;
  esac
}
# trial <branch>: shows the branch, and fails unless it is one of the two trial branches.
trial() {
  local shown
  trial_name "${1:-}" || return 1
  shown="$(neon branches get "$1" --project-id "${PROJECT:?}" --output json)" || return 1
  grep -E '^  "(id|name|default|created_at)":' <<<"$shown"
  grep -q "^  \"name\": \"$1\"" <<<"$shown" && grep -q '^  "default": false' <<<"$shown" ||
    { echo "STOP: this is not a trial branch, or it is the default branch"; return 1; }
}
```

Changes nothing. Undo: close the window.

## 2. Look at the branches

```bash
neon branches list --project-id "${PROJECT:?}"
```

Reads only. Expect `production` as the default branch and no `maktab-server-trial`. Keep the list for step 10. If the default branch has another name, stop: step 3 names `production`.

## 3. Create the branch

```bash
RESET_FOR=''
EXPIRES="$(date -u -d '+3 days' +%Y-%m-%dT%H:%M:%SZ)"
trial_name "${BRANCH:?}" && neon branches create --project-id "${PROJECT:?}" --name "${BRANCH:?}" --parent production \
  --schema-only --no-secrets --expires-at "${EXPIRES:?}"
trial "${BRANCH:?}"
```

Creates a new branch with its own compute, which Neon deletes after 3 days. `--schema-only` copies table definitions and roles from `production`, but no rows. Neon reads `production` for this and does not change it. A new branch in the same project always starts from an existing one; step 4 adds the empty database. The last command reads only: expect the new branch with `"default": false`.

It fails when the plan's limit of root branches is reached. It also fails when [any role on `production` has no password stored by Neon](https://neon.com/docs/guides/branching-schema-only#key-points-about-schema-only-branches). Then stop. Do not leave out `--schema-only`, because that copies the data.

> **This will stop working later.** `migrate` creates service roles that cannot log in and have no password (such as `maktab_app`), and Neon counts [a `NOLOGIN` role](https://neon.com/docs/manage/roles) as a role without a password. So by Neon's rules, once the migrations have run on `production`, no schema-only branch can be made from it. We have not tried it. From then on, use a separate Neon project for trials.

Undo: `trial "${BRANCH:?}" && neon branches delete "${BRANCH:?}" --project-id "${PROJECT:?}"`

## 4. Give the owner a new password and create the empty database

```bash
RESET_FOR='' OWNER_PASSWORD='' DB_HOST=''
trial "${BRANCH:?}" && neon roles list --project-id "${PROJECT:?}" --branch "${BRANCH:?}"
OWNER='<owner-role-from-the-list>'
```

Reads only, and forgets an earlier password reset. The owner is usually `neondb_owner`.

**Until the next command has run, treat the owner's password on this branch as the password of `production`.** A new branch [has the same roles and passwords as its parent](https://neon.com/docs/manage/branches) unless the parent is a protected branch. Neon does not say it separately for schema-only branches.

```bash
RESET_FOR='' OWNER_PASSWORD='' DB_HOST=''
trial "${BRANCH:?}" && neon roles reset-password "${OWNER:?}" --project-id "${PROJECT:?}" --branch "${BRANCH:?}" >/dev/null &&
  RESET_FOR="$PROJECT/$BRANCH/$OWNER" && echo "new password set on $BRANCH"
```

Neon makes a new password for this role on this branch only: "[Resets are branch-scoped](https://neon.com/docs/manage/roles)". The password on `production` stays as it is. The command would print the new password, so its output is thrown away. It must end with `new password set`. If it does not, stop. Step 5 then refuses to fetch the password: it needs a reset that succeeded in this window, for the same project, branch and owner.

Other roles that can log in keep the passwords they have on `production`. This trial does not use them.

```bash
trial "${BRANCH:?}" && neon databases create --project-id "${PROJECT:?}" --branch "${BRANCH:?}" --name "${DB:?}" --owner-name "${OWNER:?}"
```

Creates an empty database on the trial branch.

Undo: `trial "${BRANCH:?}" && neon databases delete "${DB:?}" --project-id "${PROJECT:?}" --branch "${BRANCH:?}"`

## 5. Build the addresses, without showing them

```bash
# owner_of <branch>: fetches the owner's address of that branch into this window, but only
# after step 4 set a new password on the trial branch. The copy in step 9 takes that one over.
owner_of() {
  local url
  OWNER_PASSWORD='' DB_HOST=''
  [ "${RESET_FOR:-}" = "${PROJECT:?}/${BRANCH:?}/${OWNER:?}" ] ||
    { echo "STOP: no new owner password was set in this window. Do step 4 again."; return 1; }
  trial "${1:-}" || return 1
  url="$(neon connection-string "$1" --project-id "${PROJECT:?}" --database-name "${DB:?}" --role-name "${OWNER:?}")" || return 1
  url="${url#*://}"
  OWNER_PASSWORD="${url%%@*}"; OWNER_PASSWORD="${OWNER_PASSWORD#*:}"
  url="${url#*@}"; DB_HOST="${url%%/*}"
  echo "host: ${DB_HOST:?}"
}
owner_of "${BRANCH:?}"

login() { : "${DB_HOST:?}"; printf 'postgresql://%s:%s@%s/%s?sslmode=verify-full' "$1" "$(openssl rand -hex 32)" "${DB_HOST/./-pooler.}" "${DB:?}"; }
APP_URL="$(login maktab_login_app)"
DRIVE_APP_URL="$(login maktab_login_drive_app)"
DRIVE_LOCATOR_URL="$(login maktab_login_drive_locator)"
COLLAB_URL="$(login maktab_login_collab)"
```

Reads the owner's address of the trial branch and makes four random passwords. Everything stays in this window, and only the host name is shown. **Check in the Neon Console that this host belongs to `maktab-server-trial`** (Branches, then the branch, then its compute). If it belongs to `production`, close the window and stop.

Undo: close the window.

## 6. Get the image that CI tested

```bash
COMMIT='<full SHA of the reviewed commit>'
gh run list -R Hamza-Labs-Core/Maktab --workflow ci.yml --commit "${COMMIT:?}" --json databaseId,headSha,event,conclusion,url
RUN='<databaseId from the list>'
```

Reads only. Use only a run of the reviewed commit with `"conclusion": "success"`. Never use an image from another run, or one built on this computer.

```bash
gh run download "${RUN:?}" -R Hamza-Labs-Core/Maktab -n maktab-server-image -D "maktab-server-image-${COMMIT:?}"
docker load -i "maktab-server-image-${COMMIT:?}/maktab-server-image.tar.gz"
docker image inspect maktab-server --format '{{index .Config.Labels "org.opencontainers.image.revision"}}' | grep -x "${COMMIT:?}" ||
  echo "STOP: this is not the image of the reviewed commit"
```

Downloads and loads the image and compares the commit written in it. CI keeps it for 7 days; after that, run CI again on that commit. For a pull request, CI tests and builds the commit merged into `main` as `main` was at that moment.

Undo: `docker rmi maktab-server` and delete the downloaded folder.

## 7. Check the owner, then prepare the database

```bash
# sql <statement>: runs it as the owner, on the host that owner_of fetched last.
sql() {
  PGPASSWORD="${OWNER_PASSWORD:?}" docker run --rm -e PGPASSWORD -e PGHOST="${DB_HOST:?}" -e PGUSER="${OWNER:?}" \
    -e PGDATABASE="${DB:?}" -e PGSSLMODE=require -e PGCHANNELBINDING=require \
    postgres:18@sha256:5bf055c7e002b432aea71501b03b09c53097f68e4456a87529efb48637fae579 \
    psql -v ON_ERROR_STOP=1 -c "$1"
}
sql "SELECT current_user, rolsuper, rolcreaterole, rolcreatedb, rolbypassrls, version() FROM pg_roles WHERE rolname = current_user"
```

Reads only. The password goes to `psql` through its environment, and channel binding makes sure that the server is the one that knows it. Expect `rolsuper = f` and `t` for the other three, on PostgreSQL 18. If `rolbypassrls` is `f`, stop: the migrations need it.

```bash
LOGINS=(-e MAKTAB_APP_DATABASE_URL -e MAKTAB_DRIVE_APP_DATABASE_URL -e MAKTAB_DRIVE_LOCATOR_DATABASE_URL -e MAKTAB_COLLAB_DATABASE_URL)
with_logins() {
  MAKTAB_APP_DATABASE_URL="${APP_URL:?}" MAKTAB_DRIVE_APP_DATABASE_URL="${DRIVE_APP_URL:?}" \
    MAKTAB_DRIVE_LOCATOR_DATABASE_URL="${DRIVE_LOCATOR_URL:?}" MAKTAB_COLLAB_DATABASE_URL="${COLLAB_URL:?}" "$@"
}
migrate() {
  MAKTAB_OWNER_DATABASE_URL="postgresql://${OWNER:?}:${OWNER_PASSWORD:?}@${DB_HOST:?}/${DB:?}?sslmode=verify-full" \
    with_logins docker run --rm --pull=never -e MAKTAB_OWNER_DATABASE_URL "${LOGINS[@]}" maktab-server migrate
}
migrate
migrate
```

Creates the tables, functions and roles in `maktab_trial`, and the four logins on the trial branch. The second run must succeed too and only sets the same passwords again. Expect `migrations: all 18 are in the database` and four `login: ... is ready` lines both times.

**If it stops halfway** (the connection drops, or you press Ctrl+C), run `migrate` again. Each migration and the note that it ran are saved together, so an interrupted one is undone and done again. The error names the migration. "another migration is running" right after an interruption means that Neon is still ending the old connection: wait a minute. If a migration says "already exists", do not repair it by hand: delete the database and make it again (step 4).

Neon keeps the text of recent statements, passwords included, in `pg_stat_statements` when that extension is on ([Neon: password logging](https://neon.com/docs/manage/roles)). These four passwords exist on this branch only.

```bash
sql "SELECT cardinality(public.show_trgm(U&'\0645\0631\062D\0628\0627')) AS arabic_trigrams"
```

Reads only. Expect 6. With 0, Arabic search would not work in a database with this locale.

Undo: delete the database and make it again (step 4). The roles stay on the branch until the branch is deleted (step 10).

## 8. Start the server and look at it

```bash
with_logins docker run -d --pull=never --name maktab-trial -p 127.0.0.1:8080:8080 \
  -e MAKTAB_ENVIRONMENT=qa -e MAKTAB_REGION=eu "${LOGINS[@]}" maktab-server
curl -i http://127.0.0.1:8080/livez
curl -i http://127.0.0.1:8080/readyz
curl -i -H 'host: eu.maktab.qa.hamzalabs.dev' http://127.0.0.1:8080/s/anything
```

Starts the server on this computer only, without the owner's address. Expect `200`, then `200` with `{"ready":true}`, then `503` with `route_closed`. Use `-e MAKTAB_REGION=us` and the host `us.maktab.qa.hamzalabs.dev` if the project is in the United States. Until the container is removed, `docker inspect maktab-trial` shows the four login passwords to anyone who may use Docker on this computer.

Then test a sleeping database. Leave everything alone for 6 minutes, check that the Console shows the compute as idle, and run:

```bash
curl -s -w '\n%{http_code} in %{time_total}s\n' http://127.0.0.1:8080/readyz
```

Expect `200`, a little slower than before.

Undo: `docker rm -f maktab-trial`

## 9. Does a new child branch notice that it is a copy?

After a restore, sign-in must stay closed until revocations have been applied again. The database notices a restore by a changed system identifier or timeline, and `auth_restore_pending()` then says `t`. Neon does not say whether a branch changes either.

First take the expiry date off the trial branch: Neon allows [no child of a branch that expires](https://neon.com/docs/guides/branch-expiration). The copy gets one instead.

```bash
trial "${BRANCH:?}" && neon branches set-expiration "${BRANCH:?}" --project-id "${PROJECT:?}"
trial "${BRANCH:?}" && neon branches create --project-id "${PROJECT:?}" --name "${BRANCH:?}-copy" --parent "${BRANCH:?}" --no-secrets \
  --expires-at "$(date -u -d '+1 day' +%Y-%m-%dT%H:%M:%SZ)"
```

Creates a copy of the trial branch, not of `production`. Neon deletes it after a day. Then ask both branches:

```bash
ask() {
  sql "SELECT system_identifier, substr(pg_walfile_name(pg_current_wal_lsn()), 1, 8) AS timeline FROM pg_control_system()"
  sql "BEGIN; GRANT maktab_identity_restore TO CURRENT_USER WITH INHERIT FALSE, SET TRUE; SET LOCAL ROLE maktab_identity_restore; SELECT public.auth_restore_pending(); ROLLBACK"
}
owner_of "${BRANCH:?}" && ask
( owner_of "${BRANCH:?}-copy" && ask )
```

Changes nothing: the second question gives the owner a role for a moment and takes it back. Expect `auth_restore_pending = f` on the trial branch. On the copy:

| The copy shows | What it proves |
|---|---|
| The same two values, and `f` | The automatic fence does **not** work for a child branch, and nothing suggests that it works for other restores. |
| Another value, and `t` | It works for **a new child branch only**. It says nothing about an instant restore in place or a restore from a snapshot. |
| Anything else | Stop and report it: the check itself does not work as expected. |

In every case, [fencing by hand](r2-blob-gateway-dr-restore.md#mandatory-restore-sequence-before-re-opening-traffic) stays mandatory after every restore. To drop that rule for one kind of restore, that kind must be tested first.

Now delete the copy and give the trial branch its expiry date back:

```bash
trial "${BRANCH:?}-copy" && neon branches delete "${BRANCH:?}-copy" --project-id "${PROJECT:?}"
trial "${BRANCH:?}" && neon branches set-expiration "${BRANCH:?}" --project-id "${PROJECT:?}" --expires-at "${EXPIRES:?}"
```

If you stop before this, the trial branch has no expiry date: do step 10.

## 10. Remove everything

**Run step 1 again first**, also in the same window. Then one command at a time:

```bash
docker rm -f maktab-trial
trial "${BRANCH:?}-copy" && neon branches delete "${BRANCH:?}-copy" --project-id "${PROJECT:?}"
```

`Branch maktab-server-trial-copy not found` is fine: step 9 deleted it. Neon refuses to delete a branch that still has a child, so the copy goes first.

```bash
trial "${BRANCH:?}" && neon branches delete "${BRANCH:?}" --project-id "${PROJECT:?}"
neon branches list --project-id "${PROJECT:?}"
```

Each delete first shows the branch it is about to delete, and does not run if that is not a trial branch. Neon itself does not ask. This cannot be undone. The last command reads only: expect the same list as in step 2.

This deletes the server and the trial branches with their databases, roles, the four login passwords and the owner's new password. It does not touch any password on `production`. If step 4 did not set a new owner password, then the password used in the trial is still valid on `production`: reset it there, together with whoever runs what uses it.

Then close the window, and delete the image and the downloaded folder (step 6).
