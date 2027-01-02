-- A member who became a guest and later returned has a new tenure.
BEGIN;
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- A replay can produce a different tenure from the original transaction.
-- Bind that actual outcome to the immutable applied ID. NULL is a non-member
-- entry or fence marker. The nil UUID denotes an absent member.
ALTER TABLE public.drive_ledger_applied
    ADD COLUMN membership_after uuid,
    ADD COLUMN membership_limit bigint,
    ADD COLUMN membership_checksum bytea;

CREATE OR REPLACE FUNCTION public.workspace_member_tenure() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, public, pg_temp AS $$
BEGIN
    IF OLD.kind IS DISTINCT FROM NEW.kind
       OR NOT (OLD.active AND NEW.active)
       OR coalesce(least(OLD.expires_at, NEW.expires_at) <= clock_timestamp(), false) THEN
        NEW.tenure := gen_random_uuid();
    ELSIF OLD.expires_at IS NOT NULL
          AND (NEW.expires_at IS NULL OR NEW.expires_at > OLD.expires_at) THEN
        -- Ordinary unbroken renewals keep their tenure as in 0905. Only a
        -- ceiling recorded for this exact tenure prevents a wider grant.
        IF EXISTS (
            SELECT FROM public.drive_ledger_applied a
             WHERE a.tenant_id = OLD.tenant_id AND a.workspace_id = OLD.workspace_id
               AND a.membership_after = OLD.tenure AND a.membership_limit IS NOT NULL
               AND (NEW.expires_at IS NULL OR extract(epoch FROM NEW.expires_at) > a.membership_limit)
        ) THEN
            RAISE EXCEPTION 'workspace membership expiry exceeds recorded limit' USING ERRCODE = 'MK409';
        END IF;
    END IF;
    RETURN NEW;
END $$;
REVOKE ALL ON FUNCTION public.workspace_member_tenure() FROM PUBLIC;
COMMIT;
