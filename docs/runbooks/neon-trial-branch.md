# Try the server on a separate, empty Neon branch

This tries `maktab-server` on a new branch of the existing Neon project, in a new empty database. It never connects to, changes or deletes the branch `production`. Nothing is deployed: the server runs on your own computer.

**Rules**

- Confirm each `neon` command before it runs. Run one step at a time and stop when a result differs from the one described.
- Every `neon` command below names the project and, where it matters, the branch. Never leave `--branch` out: without it Neon uses the default branch, which is `production`.
- Replace what stands in `<angle brackets>`. Do not write a real address or password into this file, a ticket or a chat.
- Use one Git Bash window for all steps. The secrets live only in that window.

**You need** the Neon CLI 4.9 or later (`neon --version`), already signed in; Docker; `gh`; `openssl`; `curl`.

Commands follow the Neon documentation of 24 December 2026: [branches](https://neon.com/docs/cli/branches), [databases](https://neon.com/docs/cli/databases), [roles](https://neon.com/docs/cli/roles), [connection-string](https://neon.com/docs/cli/connection-string), [schema-only branches](https://neon.com/docs/guides/branching-schema-only).

## 1. Set the names

```bash
PROJECT='<neon-project-id>'
BRANCH='maktab-server-trial'
DB='maktab_trial'
```

Changes nothing. Undo: close the window.

## 2. Look at the branches

```bash
neon branches list --project-id "$PROJECT"
```

Reads only. Expect `production` and no `maktab-server-trial`.

## 3. Create the branch

```bash
neon branches create --project-id "$PROJECT" --name "$BRANCH" --schema-only --no-secrets
```

Creates a new branch with its own compute. `--schema-only` copies table definitions and roles from `production`, but no rows. Neon reads `production` for this and does not change it. A new branch in the same project always starts from an existing one; step 4 adds the empty database.

It fails if a role on `production` has no password stored by Neon, or if the plan's limit of root branches is reached (3 on Free, 5 on Launch). Then stop. Do not leave out `--schema-only`, because that copies the data.

Undo: `neon branches delete "$BRANCH" --project-id "$PROJECT"`

## 4. Create the empty database

```bash
neon roles list --project-id "$PROJECT" --branch "$BRANCH"
OWNER='<owner-role-from-the-list>'
neon databases create --project-id "$PROJECT" --branch "$BRANCH" --name "$DB" --owner-name "$OWNER"
```

The first command reads. The last one creates an empty database on the trial branch, owned by the project's own role (usually `neondb_owner`).

Undo: `neon databases delete "$DB" --project-id "$PROJECT" --branch "$BRANCH"`

## 5. Build the addresses, without showing them

```bash
OWNER_URL="$(neon connection-string "$BRANCH" --project-id "$PROJECT" --database-name "$DB" --role-name "$OWNER")"
rest="${OWNER_URL#*@}"; DIRECT_HOST="${rest%%/*}"
POOLED_HOST="${DIRECT_HOST/./-pooler.}"
address() { printf 'postgresql://%s:%s@%s/%s?sslmode=verify-full' "$1" "$(openssl rand -hex 32)" "$POOLED_HOST" "$DB"; }
export MAKTAB_OWNER_DATABASE_URL="$OWNER_URL"
export MAKTAB_APP_DATABASE_URL="$(address maktab_login_app)"
export MAKTAB_DRIVE_APP_DATABASE_URL="$(address maktab_login_drive_app)"
export MAKTAB_DRIVE_LOCATOR_DATABASE_URL="$(address maktab_login_drive_locator)"
export MAKTAB_COLLAB_DATABASE_URL="$(address maktab_login_collab)"
echo "$DIRECT_HOST"
```

Reads the owner's address of the trial branch, makes four random passwords and keeps everything in this window. It prints only the host name. **Check in the Neon Console that this host belongs to `maktab-server-trial`** (Branches, then the branch, then its compute). If it belongs to `production`, close the window and stop.

Undo: close the window.

## 6. Get the image that CI tested

```bash
gh run download '<ci-run-id>' -R Hamza-Labs-Core/Maktab -n maktab-server-image -D maktab-server-image
docker load -i maktab-server-image/maktab-server-image.tar.gz
```

Downloads and loads the image. CI keeps it for 7 days.

Undo: `docker rmi maktab-server` and delete the folder `maktab-server-image`.

## 7. Check the owner, then prepare the database

```bash
sql() { docker run --rm -e MAKTAB_OWNER_DATABASE_URL postgres:18 sh -c 'psql "$MAKTAB_OWNER_DATABASE_URL" -v ON_ERROR_STOP=1 -c "$1"' sh "$1"; }
sql "SELECT current_user, rolsuper, rolcreaterole, rolcreatedb, rolbypassrls, version() FROM pg_roles WHERE rolname = current_user"
```

Reads only. Expect `rolsuper = f` and `t` for the other three, on PostgreSQL 18. If `rolbypassrls` is `f`, stop: the migrations need it.

```bash
migrate() {
  docker run --rm -e MAKTAB_OWNER_DATABASE_URL -e MAKTAB_APP_DATABASE_URL -e MAKTAB_DRIVE_APP_DATABASE_URL \
    -e MAKTAB_DRIVE_LOCATOR_DATABASE_URL -e MAKTAB_COLLAB_DATABASE_URL maktab-server migrate
}
migrate
migrate
```

Creates the tables, functions and roles in `maktab_trial`, and the four logins on the trial branch. The second run must succeed too and only sets the same passwords again. Expect `migrations: all 18 are in the database` and four `login: ... is ready` lines both times.

Neon keeps the text of recent statements, passwords included, in `pg_stat_statements` when that extension is on ([Neon: password logging](https://neon.com/docs/manage/roles#manage-roles-with-sql)). These passwords end with the branch.

```bash
sql "SELECT cardinality(public.show_trgm(U&'\0645\0631\062D\0628\0627')) AS arabic_trigrams"
```

Reads only. Expect 6. With 0, Arabic search would not work in a database with this locale.

Undo: delete the database and make it again (step 4). The roles stay on the branch until the branch is deleted (step 10).

## 8. Start the server and look at it

```bash
docker run -d --name maktab-trial -p 127.0.0.1:8080:8080 -e MAKTAB_ENVIRONMENT=qa -e MAKTAB_REGION=eu \
  -e MAKTAB_APP_DATABASE_URL -e MAKTAB_DRIVE_APP_DATABASE_URL \
  -e MAKTAB_DRIVE_LOCATOR_DATABASE_URL -e MAKTAB_COLLAB_DATABASE_URL maktab-server
curl -i http://127.0.0.1:8080/livez
curl -i http://127.0.0.1:8080/readyz
curl -i -H 'host: eu.maktab.qa.hamzalabs.dev' http://127.0.0.1:8080/s/anything
```

Starts the server on this computer only, without the owner's address. Expect `200`, then `200` with `{"ready":true}`, then `503` with `route_closed`. Use `-e MAKTAB_REGION=us` and the host `us.maktab.qa.hamzalabs.dev` if the project is in the United States.

Then test a sleeping database. Leave everything alone for 6 minutes, check that the Console shows the compute as idle, and run:

```bash
curl -s -w '\n%{http_code} in %{time_total}s\n' http://127.0.0.1:8080/readyz
```

Expect `200`, a little slower than before.

Undo: `docker rm -f maktab-trial`

## 9. Does a restored copy notice that it is a copy?

After a restore, the database must close sign-in until revocations have been applied again. It notices a restore by a changed system identifier or timeline. Neon does not say whether a branch changes either.

```bash
copy_check="SELECT system_identifier, substr(pg_walfile_name(pg_current_wal_lsn()), 1, 8) AS timeline FROM pg_control_system()"
sql "$copy_check"
neon branches create --project-id "$PROJECT" --name "$BRANCH-copy" --parent "$BRANCH" --no-secrets
MAKTAB_OWNER_DATABASE_URL="$(neon connection-string "$BRANCH-copy" --project-id "$PROJECT" --database-name "$DB" --role-name "$OWNER")" sql "$copy_check"
```

Creates a copy of the trial branch (not of `production`) and reads the two values on both. If both rows are the same, the automatic fence does **not** work on Neon, and that must be solved before anyone shares a document.

Undo: `neon branches delete "$BRANCH-copy" --project-id "$PROJECT"`

## 10. Remove everything

```bash
docker rm -f maktab-trial
neon branches delete "$BRANCH-copy" --project-id "$PROJECT"
neon branches delete "$BRANCH" --project-id "$PROJECT"
neon branches list --project-id "$PROJECT"
```

Deletes the server and both trial branches with their databases, roles and passwords. This cannot be undone. Read the branch name in each command before you confirm it. The last command reads only: expect the same list as in step 2. Then close the window.
