//! Regional PostgreSQL role posture shared by every runtime database adapter.
//!
//! Runtime login roles are `LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS NOCREATEROLE
//! NOCREATEDB NOREPLICATION`, own nothing, hold no direct grants and are members of
//! exactly one service role, granted `WITH INHERIT FALSE, SET TRUE` (and no ADMIN). A
//! pooled connection therefore holds no table privileges until a transaction runs
//! [`SET_APP_ROLE_SQL`] and then [`PIN_SEARCH_PATH_SQL`]. Before a connection joins the
//! pool the adapter runs [`RUNTIME_ROLE_POSTURE_SQL`] (with the service role name as `$1`)
//! and refuses the connection unless [`RolePosture::verify`] accepts the row. The service
//! role itself (what every transaction becomes) must be unprivileged, own nothing and
//! belong to no other role. When a connection goes back to the pool the adapter runs
//! [`RESET_ON_RETURN_SQL`].
//!
//! This crate carries no database driver (it also builds for `wasm32`), so adapters run
//! the SQL and hand the row's values to [`RolePosture`].

/// The identity and native service role (`0401_identity.sql`, `0402_devices.sql`).
pub const APP_SERVICE_ROLE: &str = "maktab_app";

/// The Drive and R2 blob gateway service role (`0601_drive.sql`, `0301_drive_blob_grants.sql`).
pub const DRIVE_APP_SERVICE_ROLE: &str = "maktab_drive_app";

/// The Drive background purge/GC service role (`0601_drive.sql`, `0301_drive_blob_grants.sql`).
pub const DRIVE_PURGE_SERVICE_ROLE: &str = "maktab_drive_purge";

/// The Drive admin service role (`0601_drive.sql`, `0301_drive_blob_grants.sql`).
pub const DRIVE_ADMIN_SERVICE_ROLE: &str = "maktab_drive_admin";

/// First statement of every application transaction: become `maktab_app` until the
/// transaction ends.
pub const SET_APP_ROLE_SQL: &str = "SET LOCAL ROLE maktab_app";

/// First statement of every Drive / R2 blob gateway transaction: become `maktab_drive_app`
/// until the transaction ends.
pub const SET_DRIVE_APP_ROLE_SQL: &str = "SET LOCAL ROLE maktab_drive_app";

/// First statement of every Drive purge/GC transaction: become `maktab_drive_purge` until the
/// transaction ends.
pub const SET_DRIVE_PURGE_ROLE_SQL: &str = "SET LOCAL ROLE maktab_drive_purge";

/// First statement of every Drive admin transaction: become `maktab_drive_admin` until the
/// transaction ends.
pub const SET_DRIVE_ADMIN_ROLE_SQL: &str = "SET LOCAL ROLE maktab_drive_admin";

/// Second statement, after the role switch, so neither the login's nor the role's
/// settings can reorder name resolution. Transaction-local.
pub const PIN_SEARCH_PATH_SQL: &str =
    "SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true)";

/// Drive transaction-local `search_path` pin including trailing `pg_temp` (matches `0601_drive`).
pub const PIN_DRIVE_SEARCH_PATH_SQL: &str =
    "SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true)";

/// [`SET_APP_ROLE_SQL`] and [`PIN_SEARCH_PATH_SQL`] as one string. Two statements: send it
/// only through the simple-query protocol (for example `batch_execute`); with the
/// extended protocol, run the two constants separately, in order.
pub const BEGIN_APP_TRANSACTION_SQL: &str = "SET LOCAL ROLE maktab_app; \
     SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true);";

/// The collaboration service role (`0501_collab_genesis.sql`).
pub const COLLAB_SERVICE_ROLE: &str = "maktab_collab";

/// Reads the audit chain of a region, for its administrators and its checkpoints.
pub const AUDIT_SIGNER_SERVICE_ROLE: &str = "maktab_audit_signer";

/// First statement of every collaboration transaction: become `maktab_collab` until the
/// transaction ends.
pub const SET_COLLAB_ROLE_SQL: &str = "SET LOCAL ROLE maktab_collab";

/// [`SET_COLLAB_ROLE_SQL`] and [`PIN_SEARCH_PATH_SQL`] as one string for simple-query
/// execution (`batch_execute`).
pub const BEGIN_COLLAB_TRANSACTION_SQL: &str = "SET LOCAL ROLE maktab_collab; \
     SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true);";

/// The isolated share-secret locator service role (`0602_acl.sql`). Its transactions bind
/// only [`LOOKUP_GUC`], never a tenant or workspace scope.
pub const DRIVE_LOCATOR_SERVICE_ROLE: &str = "maktab_drive_locator";

/// The identity restore role (`0610_identity_restore_fence.sql`): the only role that may
/// fence the identity store, read which ledger entries it has applied, and lift the fence.
pub const IDENTITY_RESTORE_SERVICE_ROLE: &str = "maktab_identity_restore";

/// Start of every transaction of the identity restore path.
pub const BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL: &str = "SET LOCAL ROLE maktab_identity_restore; \
     SELECT pg_catalog.set_config('search_path', 'pg_catalog, public, pg_temp', true);";

/// First statement of every locator transaction.
pub const SET_DRIVE_LOCATOR_ROLE_SQL: &str = "SET LOCAL ROLE maktab_drive_locator";

/// Transaction-local tenant scope setting.
pub const TENANT_GUC: &str = "maktab.tenant_id";

/// Transaction-local workspace scope setting.
pub const WORKSPACE_GUC: &str = "maktab.workspace_id";

/// Transaction-local region scope setting.
pub const REGION_GUC: &str = "maktab.region";

/// Transaction-local hex digest a locator transaction may look up.
pub const LOOKUP_GUC: &str = "maktab.lookup_hex";

/// Bind [`LOOKUP_GUC`] for the current transaction. `$1` is the lowercase hex digest; the
/// value is always a bind parameter, never formatted into SQL.
pub const SET_LOOKUP_SQL: &str =
    "SELECT pg_catalog.set_config('maktab.lookup_hex', $1::text, true)";

/// Run outside any transaction when a connection returns to the pool, so no session
/// state (role, settings, prepared statements, temporary objects) carries over.
pub const RESET_ON_RETURN_SQL: &str = "DISCARD ALL";

/// One row describing the session's login role (`session_user`) and the service role
/// named by `$1` (text). Columns, in order:
///
/// 0. `login_privileged` (bool): SUPERUSER, BYPASSRLS, CREATEROLE, CREATEDB or REPLICATION.
/// 1. `login_inherits` (bool): the login has INHERIT.
/// 2. `member_of` (text[]): distinct roles the login is a direct member of, sorted.
/// 3. `disallowed_grants` (bigint): memberships granted with INHERIT, with ADMIN or
///    without SET.
/// 4. `direct_grants` (bigint): ACL entries naming the login on any relation or function.
/// 5. `login_owns` (bool): the login owns an object in this database, a shared object or
///    any database.
/// 6. `service_privileged` (bool): the service role has SUPERUSER, BYPASSRLS, CREATEROLE,
///    CREATEDB, REPLICATION or LOGIN, or does not exist.
/// 7. `service_memberships` (bigint): roles the service role itself belongs to.
/// 8. `service_owns` (bool): the service role owns anything (as for the login).
pub const RUNTIME_ROLE_POSTURE_SQL: &str = "\
WITH login AS ( \
    SELECT r.* FROM pg_catalog.pg_roles r WHERE r.rolname = session_user \
), service AS ( \
    SELECT r.* FROM pg_catalog.pg_roles r WHERE r.rolname = $1::text \
), owners AS ( \
    SELECT d.refobjid AS role_oid \
      FROM pg_catalog.pg_shdepend d \
     WHERE d.refclassid = 'pg_catalog.pg_authid'::pg_catalog.regclass \
       AND d.deptype = 'o' \
       AND d.dbid IN (0, (SELECT oid FROM pg_catalog.pg_database \
                           WHERE datname = pg_catalog.current_database())) \
    UNION ALL \
    SELECT datdba FROM pg_catalog.pg_database \
) \
SELECT l.rolsuper OR l.rolbypassrls OR l.rolcreaterole OR l.rolcreatedb OR l.rolreplication, \
       l.rolinherit, \
       ARRAY(SELECT DISTINCT g.rolname::text \
               FROM pg_catalog.pg_auth_members m \
               JOIN pg_catalog.pg_roles g ON g.oid = m.roleid \
              WHERE m.member = l.oid \
              ORDER BY 1), \
       (SELECT count(*) FROM pg_catalog.pg_auth_members m \
         WHERE m.member = l.oid \
           AND (m.inherit_option OR m.admin_option OR NOT m.set_option)), \
       (SELECT count(*) FROM pg_catalog.pg_class c, pg_catalog.aclexplode(c.relacl) a \
         WHERE a.grantee = l.oid) \
       + (SELECT count(*) FROM pg_catalog.pg_proc p, pg_catalog.aclexplode(p.proacl) a \
           WHERE a.grantee = l.oid), \
       EXISTS (SELECT 1 FROM owners o WHERE o.role_oid = l.oid), \
       coalesce((SELECT s.rolsuper OR s.rolbypassrls OR s.rolcreaterole OR s.rolcreatedb \
                        OR s.rolreplication OR s.rolcanlogin FROM service s), true), \
       (SELECT count(*) FROM pg_catalog.pg_auth_members m, service s \
         WHERE m.member = s.oid), \
       EXISTS (SELECT 1 FROM owners o, service s WHERE o.role_oid = s.oid) \
  FROM login l";

/// The values of one [`RUNTIME_ROLE_POSTURE_SQL`] row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolePosture {
    pub login_privileged: bool,
    pub login_inherits: bool,
    pub member_of: Vec<String>,
    pub disallowed_grants: i64,
    pub direct_grants: i64,
    pub login_owns: bool,
    pub service_privileged: bool,
    pub service_memberships: i64,
    pub service_owns: bool,
}

/// Why a connection was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RolePostureError {
    /// The login is a superuser or has BYPASSRLS, CREATEROLE, CREATEDB or REPLICATION.
    Privileged,
    /// The login inherits privileges (`INHERIT`, or a membership granted with INHERIT,
    /// with ADMIN or without SET).
    Inherits,
    /// The login is not a direct member of exactly the expected service role.
    Membership,
    /// The login holds privileges granted to it directly.
    DirectGrant,
    /// The login owns objects, which would bypass forced row-level security.
    Owner,
    /// The service role is missing, can log in, or has SUPERUSER, BYPASSRLS, CREATEROLE,
    /// CREATEDB or REPLICATION.
    ServiceRolePrivileged,
    /// The service role itself belongs to another role.
    ServiceRoleMember,
    /// The service role owns objects.
    ServiceRoleOwner,
}

impl RolePosture {
    /// The values of a [`RUNTIME_ROLE_POSTURE_SQL`] row.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn from_row(row: &postgres::Row) -> Self {
        Self {
            login_privileged: row.get(0),
            login_inherits: row.get(1),
            member_of: row.get(2),
            disallowed_grants: row.get(3),
            direct_grants: row.get(4),
            login_owns: row.get(5),
            service_privileged: row.get(6),
            service_memberships: row.get(7),
            service_owns: row.get(8),
        }
    }

    /// Accept only an unprivileged, NOINHERIT, non-owner login without direct grants whose
    /// single membership is `service_role` (granted `WITH INHERIT FALSE, SET TRUE`), where
    /// the service role is unprivileged, owns nothing and belongs to no other role.
    pub fn verify(&self, service_role: &str) -> Result<(), RolePostureError> {
        if self.login_privileged {
            return Err(RolePostureError::Privileged);
        }
        if self.login_inherits || self.disallowed_grants != 0 {
            return Err(RolePostureError::Inherits);
        }
        if self.member_of != [service_role] {
            return Err(RolePostureError::Membership);
        }
        if self.direct_grants != 0 {
            return Err(RolePostureError::DirectGrant);
        }
        if self.login_owns {
            return Err(RolePostureError::Owner);
        }
        if self.service_privileged {
            return Err(RolePostureError::ServiceRolePrivileged);
        }
        if self.service_memberships != 0 {
            return Err(RolePostureError::ServiceRoleMember);
        }
        if self.service_owns {
            return Err(RolePostureError::ServiceRoleOwner);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Case = (fn(&mut RolePosture), RolePostureError);

    fn good() -> RolePosture {
        RolePosture {
            login_privileged: false,
            login_inherits: false,
            member_of: vec![String::from(APP_SERVICE_ROLE)],
            disallowed_grants: 0,
            direct_grants: 0,
            login_owns: false,
            service_privileged: false,
            service_memberships: 0,
            service_owns: false,
        }
    }

    #[test]
    fn accepts_only_the_single_non_inheriting_service_membership() {
        assert_eq!(good().verify(APP_SERVICE_ROLE), Ok(()));
        assert_eq!(
            good().verify("maktab_drive_app"),
            Err(RolePostureError::Membership)
        );
        let cases: [Case; 11] = [
            (|p| p.login_privileged = true, RolePostureError::Privileged),
            (|p| p.login_inherits = true, RolePostureError::Inherits),
            (|p| p.disallowed_grants = 1, RolePostureError::Inherits),
            (|p| p.member_of.clear(), RolePostureError::Membership),
            (
                |p| p.member_of.push(String::from("pg_read_all_data")),
                RolePostureError::Membership,
            ),
            (
                |p| p.member_of = vec![String::from("maktab_intermediate")],
                RolePostureError::Membership,
            ),
            (|p| p.direct_grants = 1, RolePostureError::DirectGrant),
            (|p| p.login_owns = true, RolePostureError::Owner),
            (
                |p| p.service_privileged = true,
                RolePostureError::ServiceRolePrivileged,
            ),
            (
                |p| p.service_memberships = 1,
                RolePostureError::ServiceRoleMember,
            ),
            (
                |p| p.service_owns = true,
                RolePostureError::ServiceRoleOwner,
            ),
        ];
        for (mutate, expected) in cases {
            let mut posture = good();
            mutate(&mut posture);
            assert_eq!(posture.verify(APP_SERVICE_ROLE), Err(expected));
        }
    }

    #[test]
    fn transaction_prelude_switches_role_before_pinning_search_path() {
        assert_eq!(
            BEGIN_APP_TRANSACTION_SQL,
            format!("{SET_APP_ROLE_SQL}; {PIN_SEARCH_PATH_SQL};")
        );
        assert_eq!(
            BEGIN_COLLAB_TRANSACTION_SQL,
            format!("{SET_COLLAB_ROLE_SQL}; {PIN_SEARCH_PATH_SQL};")
        );
        assert!(PIN_SEARCH_PATH_SQL.contains("pg_catalog, public, pg_temp"));
        assert!(SET_APP_ROLE_SQL.ends_with(APP_SERVICE_ROLE));
        assert!(SET_COLLAB_ROLE_SQL.ends_with(COLLAB_SERVICE_ROLE));
        assert!(SET_DRIVE_APP_ROLE_SQL.ends_with(DRIVE_APP_SERVICE_ROLE));
        assert!(SET_DRIVE_LOCATOR_ROLE_SQL.ends_with(DRIVE_LOCATOR_SERVICE_ROLE));
        assert!(PIN_DRIVE_SEARCH_PATH_SQL.contains("'pg_catalog, public, pg_temp', true"));
        assert!(BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL
            .starts_with(&format!("SET LOCAL ROLE {IDENTITY_RESTORE_SERVICE_ROLE};")));
        assert!(
            BEGIN_IDENTITY_RESTORE_TRANSACTION_SQL.contains("'pg_catalog, public, pg_temp', true")
        );
        assert!(SET_LOOKUP_SQL.contains(LOOKUP_GUC));
        assert!(SET_LOOKUP_SQL.contains("$1"));
        for guc in [TENANT_GUC, WORKSPACE_GUC, REGION_GUC, LOOKUP_GUC] {
            assert!(guc.starts_with("maktab."), "{guc}");
        }
        for role in [
            DRIVE_APP_SERVICE_ROLE,
            DRIVE_PURGE_SERVICE_ROLE,
            DRIVE_ADMIN_SERVICE_ROLE,
            DRIVE_LOCATOR_SERVICE_ROLE,
        ] {
            assert!(role.starts_with("maktab_drive_"), "{role}");
        }
        assert!(RUNTIME_ROLE_POSTURE_SQL.contains("session_user"));
        for attribute in [
            "rolsuper",
            "rolbypassrls",
            "rolcreaterole",
            "rolcreatedb",
            "rolreplication",
            "admin_option",
            "pg_shdepend",
            "datdba",
            "aclexplode",
        ] {
            assert!(RUNTIME_ROLE_POSTURE_SQL.contains(attribute), "{attribute}");
        }
    }
}
