-- What the provider sets up before we get the database. The shape follows
-- https://neon.com/docs/manage/roles#the-neonsuperuser-role: a login that is not a
-- superuser and belongs to the provider's administrator role.
CREATE ROLE provider_admin NOLOGIN NOSUPERUSER CREATEDB CREATEROLE BYPASSRLS REPLICATION;
GRANT pg_read_all_data, pg_write_all_data, pg_create_subscription, pg_maintain,
      pg_signal_autovacuum_worker TO provider_admin;
GRANT pg_monitor, pg_signal_backend TO provider_admin WITH ADMIN OPTION;
CREATE ROLE test_owner LOGIN NOSUPERUSER INHERIT CREATEDB CREATEROLE BYPASSRLS REPLICATION
    PASSWORD 'test-owner-password' IN ROLE provider_admin;
CREATE DATABASE maktab OWNER test_owner;
