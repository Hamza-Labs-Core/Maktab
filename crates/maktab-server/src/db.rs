//! Regional PostgreSQL role posture shared by every runtime database adapter.
//!
//! Runtime login roles are `LOGIN NOINHERIT NOSUPERUSER NOBYPASSRLS`, own nothing and are
//! members of exactly one service role, granted `WITH INHERIT FALSE, SET TRUE`. A pooled
//! connection therefore holds no table privileges until a transaction runs
//! [`BEGIN_APP_TRANSACTION_SQL`], which switches to the service role and pins a
//! transaction-local `search_path`. Before a connection joins the pool the adapter runs
//! [`RUNTIME_ROLE_POSTURE_SQL`] and refuses the connection unless
//! [`RolePosture::verify`] accepts the row.
//!
//! This crate carries no database driver (it also builds for `wasm32`), so adapters run
//! the SQL and hand the row's values to [`RolePosture`].

/// The identity and native service role (`0401_identity.sql`, `0402_devices.sql`).
pub const APP_SERVICE_ROLE: &str = "maktab_app";

/// First statements of every application transaction: become `maktab_app` for this
/// transaction only, then pin `search_path` after the role switch so neither the login's
/// nor the role's settings can reorder name resolution.
pub const BEGIN_APP_TRANSACTION_SQL: &str = "SET LOCAL ROLE maktab_app; \
     SELECT pg_catalog.set_config('search_path', 'pg_catalog, public', true);";

/// One row describing the session's login role. Columns, in order:
/// `rolsuper` (bool), `rolbypassrls` (bool), `rolinherit` (bool), `member_of` (text[],
/// sorted), `inheriting_grants` (bigint: memberships granted with INHERIT or without SET),
/// `service_role_memberships` (bigint: roles that `maktab_app` itself belongs to),
/// `owns_objects` (bool: the login owns a table, view, sequence or function in `public`).
pub const RUNTIME_ROLE_POSTURE_SQL: &str = "\
SELECT r.rolsuper, r.rolbypassrls, r.rolinherit, \
       ARRAY(SELECT g.rolname::text \
               FROM pg_catalog.pg_auth_members m \
               JOIN pg_catalog.pg_roles g ON g.oid = m.roleid \
              WHERE m.member = r.oid \
              ORDER BY 1) AS member_of, \
       (SELECT count(*) \
          FROM pg_catalog.pg_auth_members m \
         WHERE m.member = r.oid \
           AND (m.inherit_option OR NOT m.set_option)) AS inheriting_grants, \
       (SELECT count(*) \
          FROM pg_catalog.pg_auth_members m \
          JOIN pg_catalog.pg_roles s ON s.oid = m.member \
         WHERE s.rolname = 'maktab_app') AS service_role_memberships, \
       (EXISTS (SELECT 1 FROM pg_catalog.pg_class c \
                  JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = 'public' AND c.relowner = r.oid) \
        OR EXISTS (SELECT 1 FROM pg_catalog.pg_proc p \
                     JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                    WHERE n.nspname = 'public' AND p.proowner = r.oid)) AS owns_objects \
  FROM pg_catalog.pg_roles r \
 WHERE r.rolname = session_user";

/// The values of one [`RUNTIME_ROLE_POSTURE_SQL`] row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RolePosture {
    pub superuser: bool,
    pub bypass_rls: bool,
    pub inherits: bool,
    pub member_of: Vec<String>,
    pub inheriting_grants: i64,
    pub service_role_memberships: i64,
    pub owns_objects: bool,
}

/// Why a connection was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RolePostureError {
    /// The login is a superuser or bypasses row-level security.
    Privileged,
    /// The login inherits privileges (`INHERIT`, or a membership granted with INHERIT or
    /// without SET).
    Inherits,
    /// The login is not a member of exactly the expected service role.
    Membership,
    /// The service role itself belongs to another role.
    ServiceRoleMember,
    /// The login owns schema objects, which would bypass forced row-level security.
    Owner,
}

impl RolePosture {
    /// Accept only a NOINHERIT, unprivileged, non-owner login whose single membership is
    /// [`APP_SERVICE_ROLE`] (granted `WITH INHERIT FALSE, SET TRUE`), where the service role
    /// belongs to no other role.
    pub fn verify(&self) -> Result<(), RolePostureError> {
        if self.superuser || self.bypass_rls {
            return Err(RolePostureError::Privileged);
        }
        if self.inherits || self.inheriting_grants != 0 {
            return Err(RolePostureError::Inherits);
        }
        if self.member_of != [APP_SERVICE_ROLE] {
            return Err(RolePostureError::Membership);
        }
        if self.service_role_memberships != 0 {
            return Err(RolePostureError::ServiceRoleMember);
        }
        if self.owns_objects {
            return Err(RolePostureError::Owner);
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
            superuser: false,
            bypass_rls: false,
            inherits: false,
            member_of: vec![String::from(APP_SERVICE_ROLE)],
            inheriting_grants: 0,
            service_role_memberships: 0,
            owns_objects: false,
        }
    }

    #[test]
    fn accepts_only_the_single_non_inheriting_service_membership() {
        assert_eq!(good().verify(), Ok(()));
        let cases: [Case; 8] = [
            (|p| p.superuser = true, RolePostureError::Privileged),
            (|p| p.bypass_rls = true, RolePostureError::Privileged),
            (|p| p.inherits = true, RolePostureError::Inherits),
            (|p| p.inheriting_grants = 1, RolePostureError::Inherits),
            (|p| p.member_of.clear(), RolePostureError::Membership),
            (
                |p| p.member_of.push(String::from("maktab_preauth")),
                RolePostureError::Membership,
            ),
            (
                |p| p.service_role_memberships = 1,
                RolePostureError::ServiceRoleMember,
            ),
            (|p| p.owns_objects = true, RolePostureError::Owner),
        ];
        for (mutate, expected) in cases {
            let mut posture = good();
            mutate(&mut posture);
            assert_eq!(posture.verify(), Err(expected));
        }
    }

    #[test]
    fn transaction_prelude_switches_role_before_pinning_search_path() {
        let role = BEGIN_APP_TRANSACTION_SQL
            .find("SET LOCAL ROLE maktab_app")
            .unwrap();
        let path = BEGIN_APP_TRANSACTION_SQL
            .find("set_config('search_path', 'pg_catalog, public', true)")
            .unwrap();
        assert!(role < path);
        assert!(RUNTIME_ROLE_POSTURE_SQL.contains("session_user"));
    }
}
