BEGIN;
UPDATE maktab_live.settings SET documents=1, file_bytes=10;
INSERT INTO maktab_live.rooms(id,owner,state,policy,bytes)
  VALUES(gen_random_uuid(),'test','{}','{"owner":"test"}',10);
DO $$
DECLARE who text; kind text; allowed boolean; attempt text; soon bigint := (extract(epoch FROM now())::bigint+60)*1000; past bigint := (extract(epoch FROM now())::bigint-60)*1000;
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
    -- What a link gave and what the owner gave are two things: the higher one of what is left counts.
    UPDATE maktab_live.rooms SET policy=jsonb_build_object('owner','test',
        'grants',jsonb_build_object('both',jsonb_build_object('role','viewer','expires',soon),'ended',jsonb_build_object('role','editor','expires',past),
            'keeps',jsonb_build_object('role','editor','expires',soon)),
        'joined',jsonb_build_object('both',jsonb_build_array('e','o'),'linked',jsonb_build_array('r','c'),'late',jsonb_build_array('o'),
            'gone',jsonb_build_array('was'),'keeps',jsonb_build_array('r'),'ended',jsonb_build_array('r')),
        'links',jsonb_build_object('e',jsonb_build_object('role','editor','expires',soon),'c',jsonb_build_object('role','commenter','expires',soon),
            'r',jsonb_build_object('expires',soon),'o',jsonb_build_object('role','editor','expires',past)));
    FOR who, kind IN VALUES ('test','owner'),('both','editor'),('linked','commenter'),('keeps','editor'),('ended','viewer'),
        ('late',NULL),('gone',NULL),('nobody',NULL),('links',NULL) LOOP
        IF (SELECT maktab_live.role_of(policy,who,now()) FROM maktab_live.rooms) IS DISTINCT FROM kind THEN
            RAISE EXCEPTION '% is not %',who,kind;
        END IF;
    END LOOP;
    -- Copies for a recovery stay with whoever can still edit, by what is left to them.
    INSERT INTO maktab_live.recovery_envelopes(room,subject,generation,material)
      SELECT id,s,gen_random_uuid(),decode(repeat('00',32),'hex') FROM maktab_live.rooms, unnest(ARRAY['test','both','keeps']) s;
    UPDATE maktab_live.rooms SET policy=policy #- '{links,e}' #- '{joined,keeps}';
    IF (SELECT string_agg(subject,',' ORDER BY subject) FROM maktab_live.recovery_envelopes) IS DISTINCT FROM 'keeps,test' THEN
        RAISE EXCEPTION 'a recovery outlived the right to edit, or ended before it';
    END IF;
    -- What was kept under a grant is written under that one only.
    INSERT INTO maktab_live.changes(room,rev,id,subject,event)
      SELECT room,100,gen_random_uuid(),subject,jsonb_build_object('kind','settle','editor_only',true,'grant',generation)
      FROM maktab_live.recovery_envelopes WHERE subject='keeps';
    DELETE FROM maktab_live.changes WHERE rev=100;
    BEGIN
        INSERT INTO maktab_live.changes(room,rev,id,subject,event)
          SELECT room,100,gen_random_uuid(),'keeps',jsonb_build_object('kind','settle','editor_only',true,'grant',generation)
          FROM maktab_live.recovery_envelopes WHERE subject='test';
        RAISE EXCEPTION 'wrote under another grant';
    EXCEPTION WHEN SQLSTATE 'MK401' THEN NULL; END;
    BEGIN
        INSERT INTO maktab_live.changes(room,rev,id,subject,event)
          SELECT id,100,gen_random_uuid(),'both','{"kind":"edit"}' FROM maktab_live.rooms;
        RAISE EXCEPTION 'wrote with a link that is gone';
    EXCEPTION WHEN SQLSTATE 'MK401' THEN NULL; END;
    -- One comment names a person once.
    INSERT INTO maktab_live.mentions(room,comment,thread,subject)
      SELECT id,'00000000-0000-4000-8000-000000000002','00000000-0000-4000-8000-000000000002','reads' FROM maktab_live.rooms;
    BEGIN
        INSERT INTO maktab_live.mentions(room,comment,thread,subject)
          SELECT id,'00000000-0000-4000-8000-000000000002','00000000-0000-4000-8000-000000000002','reads' FROM maktab_live.rooms;
        RAISE EXCEPTION 'a mention was recorded twice';
    EXCEPTION WHEN unique_violation THEN NULL; END;
    -- A version has a name when somebody named it, comes from before itself, and is there once.
    INSERT INTO maktab_live.versions(room,rev,kind,label,subject) SELECT id,3,'named','Before review','test' FROM maktab_live.rooms;
    FOR attempt IN VALUES
        ($q$ SELECT id,4,'named',NULL::text,NULL::bigint FROM maktab_live.rooms $q$),
        ($q$ SELECT id,4,'other',NULL,NULL FROM maktab_live.rooms $q$),
        ($q$ SELECT id,4,'named','',NULL FROM maktab_live.rooms $q$),
        ($q$ SELECT id,4,'restore',NULL,4 FROM maktab_live.rooms $q$),
        ($q$ SELECT id,3,'auto',NULL,NULL FROM maktab_live.rooms $q$) LOOP
        BEGIN
            EXECUTE 'INSERT INTO maktab_live.versions(room,rev,kind,label,restored_from)' || attempt;
            RAISE EXCEPTION 'a wrong version was kept: %',attempt;
        EXCEPTION WHEN check_violation OR unique_violation THEN NULL; END;
    END LOOP;
    -- The audit log only grows, and only at its end.
    INSERT INTO maktab_live.organizations(id,handle,issuer,client_id)
      VALUES('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','example','https://login.example.test/tenant','client');
    FOR n IN 1..2 LOOP
        INSERT INTO maktab_live.audit_events(tenant,seq,prev,time_ms,actor,event,target,outcome,policy,op,hash)
          SELECT id,n,decode(repeat('0'||(n-1),32),'hex'),1,id,'login',id,'success',1,gen_random_uuid(),decode(repeat('0'||n,32),'hex')
          FROM maktab_live.organizations;
    END LOOP;
    FOR attempt IN VALUES
        ('UPDATE maktab_live.audit_events SET outcome=''denied'' WHERE seq=1'),
        ('DELETE FROM maktab_live.audit_events WHERE seq=2'),
        -- A gap, and a record that does not follow the last one.
        ('INSERT INTO maktab_live.audit_events SELECT tenant,4,hash,time_ms,actor,event,target,outcome,policy,op,hash FROM maktab_live.audit_events WHERE seq=2'),
        ('INSERT INTO maktab_live.audit_events SELECT tenant,3,prev,time_ms,actor,event,target,outcome,policy,op,hash FROM maktab_live.audit_events WHERE seq=2') LOOP
        BEGIN
            EXECUTE attempt;
            RAISE EXCEPTION 'the audit log was changed: %',attempt;
        EXCEPTION WHEN check_violation THEN NULL; END;
    END LOOP;
    BEGIN
        DELETE FROM maktab_live.organizations;
        RAISE EXCEPTION 'an organization took its audit log along';
    EXCEPTION WHEN foreign_key_violation OR restrict_violation THEN NULL; END;
    FOREACH attempt IN ARRAY ARRAY['http://login.example.test','https://login.example.test/?a=1','https://user@example.test'] LOOP
        BEGIN
            INSERT INTO maktab_live.organizations(handle,issuer,client_id) VALUES('other',attempt,'client');
            RAISE EXCEPTION 'took the issuer %',attempt;
        EXCEPTION WHEN check_violation THEN NULL; END;
    END LOOP;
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
    IF EXISTS (SELECT 1 FROM maktab_live.versions) THEN
        RAISE EXCEPTION 'versions outlived their room';
    END IF;
END $$;
ROLLBACK;
