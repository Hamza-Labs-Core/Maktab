-- The people of the throwaway database of crates/maktab-server/tests/image/login.sh, without any
-- session: these come only from signing in. Needs the psql variable "region".
BEGIN;
UPDATE sharing_settings SET enabled=true;
INSERT INTO organizations(tenant_id) VALUES ('10000000-0000-0000-0000-000000000001');
INSERT INTO workspaces(tenant_id,workspace_id,home_region,quota_bytes)
  VALUES ('10000000-0000-0000-0000-000000000001','10000000-0000-0000-0000-000000000002',:'region',1000000000);
INSERT INTO org_identity_bindings(tenant_id,org_handle,region,environment,identity_mode,enabled)
  VALUES ('10000000-0000-0000-0000-000000000001','login',:'region','qa','default_hamza_sso',true);
INSERT INTO identities(id,iss,sub) VALUES
  ('20000000-0000-0000-0000-000000000011','https://auth.qa.hamzalabs.dev','alice'),
  ('20000000-0000-0000-0000-000000000012','https://auth.qa.hamzalabs.dev','bob');
INSERT INTO org_members(tenant_id,actor_id,role,status)
  SELECT '10000000-0000-0000-0000-000000000001',id,'member','active' FROM identities;
INSERT INTO workspace_members(tenant_id,workspace_id,principal_id,kind)
  SELECT '10000000-0000-0000-0000-000000000001','10000000-0000-0000-0000-000000000002',id,'member' FROM identities;
INSERT INTO drive_items(tenant_id,workspace_id,item_id,kind,name,owner_id,encryption_mode)
  VALUES ('10000000-0000-0000-0000-000000000001','10000000-0000-0000-0000-000000000002',
    '20000000-0000-0000-0000-000000000001','folder','Root','20000000-0000-0000-0000-000000000011','standard');
INSERT INTO item_ancestors(tenant_id,workspace_id,ancestor_id,descendant_id,depth)
  VALUES ('10000000-0000-0000-0000-000000000001','10000000-0000-0000-0000-000000000002',
    '20000000-0000-0000-0000-000000000001','20000000-0000-0000-0000-000000000001',0);
COMMIT;
