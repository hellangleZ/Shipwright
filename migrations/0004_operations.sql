-- Existing job IDs and deduplication keys stay immutable. Replays get a new receipt.
ALTER TABLE jobs ADD COLUMN retry_of text UNIQUE;
ALTER TABLE jobs ADD COLUMN resolution jsonb;
CREATE INDEX jobs_state_seq ON jobs(state,seq DESC);
CREATE TABLE job_events (
 seq bigserial PRIMARY KEY, job_id text NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
 attempt int NOT NULL, category text NOT NULL, message text NOT NULL, created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX job_timeline ON job_events(job_id,seq);
CREATE TABLE project_options (
 pid bigint PRIMARY KEY, revision bigint NOT NULL, settings jsonb NOT NULL, editor text NOT NULL,
 updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE inference_calls (
 id bigserial PRIMARY KEY, job_id text, pid bigint NOT NULL, role text NOT NULL, provider text NOT NULL,
 model text NOT NULL, protocol text NOT NULL, ok boolean NOT NULL, latency_ms bigint NOT NULL,
 input_tokens bigint, output_tokens bigint, cached_tokens bigint, estimated_usd numeric(18,8),
 created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX inference_period ON inference_calls(created_at,pid);
CREATE TABLE notification_outbox (
 id text PRIMARY KEY, channel text NOT NULL, summary text NOT NULL, level text NOT NULL, path text NOT NULL,
 state text NOT NULL DEFAULT 'pending', created_at timestamptz NOT NULL DEFAULT now(), attempted_at timestamptz
);
CREATE INDEX pending_cards ON notification_outbox(created_at) WHERE state='pending';
CREATE FUNCTION sw_job_notice() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
 event text;
 outcome text;
BEGIN
 IF NEW.state = OLD.state THEN RETURN NEW; END IF;
 IF NEW.state='running' THEN
   INSERT INTO job_events(job_id,attempt,category,message) VALUES(NEW.id,NEW.attempt,'state','running');
   RETURN NEW;
 END IF;
 IF NEW.state NOT IN ('succeeded','failed','uncertain') THEN RETURN NEW; END IF;
 INSERT INTO job_events(job_id,attempt,category,message) VALUES(NEW.id,NEW.attempt,'state',NEW.state);
 outcome := CASE WHEN NEW.state='succeeded' THEN coalesce(NEW.result->>'status',NEW.state) ELSE NEW.state END;
 IF NEW.kind IN ('review','heal') AND outcome<>'superseded' THEN event:=NEW.kind;
 ELSIF NEW.kind='delivery' AND (NEW.task->'action') ? 'Rollback' THEN event:='rollback';
 ELSIF NEW.kind='release' AND outcome IN ('waiting_approval','blocked') THEN event:='approval';
 ELSE RETURN NEW; END IF;
 INSERT INTO notification_outbox(id,channel,summary,level,path)
 VALUES(NEW.id,event,concat_ws(' · ',NEW.scope,NEW.kind,outcome,NEW.id),
 CASE WHEN outcome IN ('failed','uncertain','blocked','incomplete','unverified') THEN 'red'
 WHEN outcome='waiting_approval' THEN 'orange' ELSE 'blue' END,
 CASE WHEN event IN ('review','heal') THEN '/reviews' ELSE '/releases' END)
 ON CONFLICT DO NOTHING;
 RETURN NEW;
END $$;
CREATE TRIGGER job_notice AFTER UPDATE OF state ON jobs FOR EACH ROW EXECUTE FUNCTION sw_job_notice();

CREATE FUNCTION sw_slo_notice() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.action_taken='recovered' OR NEW.breached AND (NEW.consecutive_breaches=1 OR NEW.action_taken IN ('rollback_failed','auto_rolled_back','rollback_skipped')) THEN
   INSERT INTO notification_outbox(id,channel,summary,level,path)
   VALUES(NEW.id,'slo',concat_ws(' · ',NEW.environment,NEW.deployment_name,NEW.action_taken,NEW.release_id),
      CASE WHEN NEW.action_taken IN ('recovered','auto_rolled_back') THEN 'green' ELSE 'red' END,'/releases') ON CONFLICT DO NOTHING;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER slo_notice AFTER INSERT ON slo_snapshots FOR EACH ROW EXECUTE FUNCTION sw_slo_notice();

-- Local IDs are independent of GitHub IDs, including on Enterprise installations.
CREATE SEQUENCE github_project_seq START WITH 4000000000000000 MAXVALUE 4999999999999999;
CREATE TABLE github_projects(
 pid bigint PRIMARY KEY DEFAULT nextval('github_project_seq'), provider_id text NOT NULL REFERENCES git_providers(id),
 remote_id bigint NOT NULL, full_name text NOT NULL, UNIQUE(provider_id,remote_id)
);
