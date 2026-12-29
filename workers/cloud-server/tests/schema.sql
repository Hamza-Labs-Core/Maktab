BEGIN;
UPDATE maktab_live.settings SET documents=1, file_bytes=10;
INSERT INTO maktab_live.rooms(id,owner,state,policy,bytes)
  VALUES(gen_random_uuid(),'test','{}','{"owner":"test"}',10);
DO $$
BEGIN
    BEGIN
        INSERT INTO maktab_live.rooms(id,owner,state,policy,bytes)
          VALUES(gen_random_uuid(),'test','{}','{"owner":"test"}',10);
        RAISE EXCEPTION 'count was not enforced';
    EXCEPTION WHEN SQLSTATE 'MK429' THEN NULL; END;
    BEGIN
        UPDATE maktab_live.rooms SET bytes=11;
        RAISE EXCEPTION 'size was not enforced';
    EXCEPTION WHEN SQLSTATE 'MK413' THEN NULL; END;
    UPDATE maktab_live.rooms SET purge_after=now();
    IF NOT EXISTS (SELECT 1 FROM maktab_live.rooms WHERE purge_after=statement_timestamp()+interval '720 hours')
       OR (SELECT active FROM maktab_live.owners WHERE subject='test') <> 0 THEN
        RAISE EXCEPTION 'trash did not release slot';
    END IF;
END $$;
ROLLBACK;
