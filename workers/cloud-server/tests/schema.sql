BEGIN;
UPDATE maktab_live.settings SET documents=1, file_bytes=10;
INSERT INTO maktab_live.rooms(id,owner,state,policy,bytes)
  VALUES(gen_random_uuid(),'test','{}','{"owner":"test"}',10);
DO $$
DECLARE who text; kind text; allowed boolean;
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
    -- A room keeps each change once, and a writer number in it has one counter for each.
    INSERT INTO maktab_live.changes(room,rev,id,subject,event,peer,counter,offer,data)
      SELECT id,1,'00000000-0000-4000-8000-000000000001','test','{}',7,0,'\x01','\x02' FROM maktab_live.rooms;
    BEGIN
        INSERT INTO maktab_live.changes(room,rev,id,subject,event,peer,counter,offer,data)
          SELECT id,2,gen_random_uuid(),'test','{}',7,0,'\x01','\x02' FROM maktab_live.rooms;
        RAISE EXCEPTION 'a writer counter was used twice';
    EXCEPTION WHEN unique_violation THEN NULL; END;
    BEGIN
        INSERT INTO maktab_live.changes(room,rev,id,subject,event,peer,counter,offer,data)
          SELECT id,2,'00000000-0000-4000-8000-000000000001','test','{}',7,1,'\x01','\x02' FROM maktab_live.rooms;
        RAISE EXCEPTION 'a change was written twice';
    EXCEPTION WHEN unique_violation THEN NULL; END;
    BEGIN
        UPDATE maktab_live.rooms SET source_sha256=repeat('0',64),source_format='docx',
            manifest_digest=repeat('1',64),import_profile='native-review';
        RAISE EXCEPTION 'genesis changed';
    EXCEPTION WHEN check_violation THEN NULL; END;
    -- What the database checks itself: the right to write, at the moment of writing.
    UPDATE maktab_live.rooms SET policy=jsonb_build_object('owner','test','grants',jsonb_build_object(
        'edits',jsonb_build_object('role','editor','expires',(extract(epoch FROM now())::bigint+60)*1000),
        'notes',jsonb_build_object('role','commenter','expires',(extract(epoch FROM now())::bigint+60)*1000),
        'reads',jsonb_build_object('role','viewer','expires',(extract(epoch FROM now())::bigint+60)*1000),
        'ended',jsonb_build_object('role','editor','expires',(extract(epoch FROM now())::bigint-60)*1000)));
    FOR who, kind, allowed IN VALUES ('edits','edit',true),('edits','comment',true),('notes','comment',true),
        ('notes','reply',true),('notes','resolve',true),('notes','edit',false),('reads','comment',false),
        ('reads','edit',false),('ended','edit',false),('nobody','edit',false),('grants','edit',false) LOOP
        BEGIN
            INSERT INTO maktab_live.changes(room,rev,id,subject,event)
              SELECT id,100,gen_random_uuid(),who,jsonb_build_object('kind',kind) FROM maktab_live.rooms;
            IF NOT allowed THEN RAISE EXCEPTION '% wrote %',who,kind; END IF;
            DELETE FROM maktab_live.changes WHERE rev=100;
        EXCEPTION WHEN SQLSTATE 'MK401' THEN
            IF allowed THEN RAISE EXCEPTION '% could not write %',who,kind; END IF;
        END;
    END LOOP;
    -- What only an editor may decide, a commenter may not: also not who was an editor a moment ago.
    FOR who, allowed IN VALUES ('test',true),('edits',true),('notes',false) LOOP
        BEGIN
            INSERT INTO maktab_live.changes(room,rev,id,subject,event)
              SELECT id,100,gen_random_uuid(),who,'{"kind":"resolve","editor_only":true}' FROM maktab_live.rooms;
            IF NOT allowed THEN RAISE EXCEPTION '% settled what somebody else began',who; END IF;
            DELETE FROM maktab_live.changes WHERE rev=100;
        EXCEPTION WHEN SQLSTATE 'MK401' THEN
            IF allowed THEN RAISE EXCEPTION '% could not settle a thread',who; END IF;
        END;
    END LOOP;
    -- One comment names a person once.
    INSERT INTO maktab_live.mentions(room,comment,thread,subject)
      SELECT id,'00000000-0000-4000-8000-000000000002','00000000-0000-4000-8000-000000000002','reads' FROM maktab_live.rooms;
    BEGIN
        INSERT INTO maktab_live.mentions(room,comment,thread,subject)
          SELECT id,'00000000-0000-4000-8000-000000000002','00000000-0000-4000-8000-000000000002','reads' FROM maktab_live.rooms;
        RAISE EXCEPTION 'a mention was recorded twice';
    EXCEPTION WHEN unique_violation THEN NULL; END;
    UPDATE maktab_live.rooms SET checkpoint='{"rev":1}';
    UPDATE maktab_live.rooms SET purge_after=now();
    IF NOT EXISTS (SELECT 1 FROM maktab_live.rooms WHERE purge_after=statement_timestamp()+interval '720 hours')
       OR (SELECT active FROM maktab_live.owners WHERE subject='test') <> 0 THEN
        RAISE EXCEPTION 'trash did not release slot';
    END IF;
    DELETE FROM maktab_live.rooms;
    IF EXISTS (SELECT 1 FROM maktab_live.changes) THEN
        RAISE EXCEPTION 'changes outlived their room';
    END IF;
    IF EXISTS (SELECT 1 FROM maktab_live.mentions) THEN
        RAISE EXCEPTION 'mentions outlived their room';
    END IF;
END $$;
ROLLBACK;
