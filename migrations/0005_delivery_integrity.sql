-- Draft manifests are stored with verified_at IS NULL. They cannot be used for rollback.
-- Preserve historical decisions and make legacy, unbound requests explicitly non-actionable.
UPDATE releases SET status='expired',approval_status='expired',
  decision=coalesce(decision,'{}'::jsonb) || '{"expiry_reason":"unbound_manifest"}'::jsonb,
  updated_at=to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
 WHERE status='waiting_approval' AND NOT (decision ? 'plan');
CREATE INDEX approval_target ON releases(namespace,deployment_name,commit_sha)
 WHERE status='waiting_approval';

-- Old rows cannot be reliably classified as either calls or probes.
ALTER TABLE inference_calls ADD COLUMN purpose text NOT NULL DEFAULT 'legacy';
ALTER TABLE inference_calls ADD COLUMN requests integer;
CREATE INDEX scoped_usage ON inference_calls(purpose,created_at DESC);
CREATE INDEX pending_review_status ON mr_reviews(gitlab_project_id, mr_iid, updated_at)
  WHERE status IN ('running','fixing');

-- Merge confirmations survive refresh errors. Follow-up tasks are deduplicated by review.
CREATE TABLE merge_followups (
 review_id text PRIMARY KEY REFERENCES mr_reviews(id),
 pid bigint NOT NULL, iid bigint NOT NULL, actor text NOT NULL, language text NOT NULL,
 confirmed_at timestamptz NOT NULL DEFAULT now(), dispatched_at timestamptz
);


-- Resolve the owner of an interrupted operation in the same transaction as its job.
-- Do not replay writes. A later review or another attempt must not be overwritten.
CREATE FUNCTION sw_task_interrupted() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE stamp text := to_char(now() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.US"Z"');
BEGIN
 IF NEW.state NOT IN ('uncertain','failed') OR
    (NEW.state=OLD.state AND NEW.resolution IS NOT DISTINCT FROM OLD.resolution) THEN RETURN NEW; END IF;
 IF NEW.kind='fix' THEN
   UPDATE mr_reviews SET status='interrupted',updated_at=stamp,
     decision=(decision-'active_job')||jsonb_build_object('interrupted_job',NEW.id)
    WHERE id=NEW.task->>'id' AND status='fixing'
      AND (decision->>'active_job'=NEW.id OR (NOT decision?'active_job' AND updated_at::timestamptz<=NEW.updated_at));
 ELSIF NEW.kind='review' THEN
   UPDATE mr_reviews SET status='interrupted',updated_at=stamp
     WHERE status='running' AND decision->>'active_job'=NEW.id;
 ELSIF NEW.kind='heal' THEN
   UPDATE ci_heals SET status='interrupted',updated_at=stamp
     WHERE status='running' AND triage->>'active_job'=NEW.id;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER task_interrupted AFTER UPDATE OF state,resolution ON jobs
 FOR EACH ROW EXECUTE FUNCTION sw_task_interrupted();
CREATE INDEX merge_dispatch ON merge_followups(confirmed_at) WHERE dispatched_at IS NULL;
