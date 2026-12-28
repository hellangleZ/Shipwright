![Shipwright — All-Rust delivery engine for GitHub and GitLab](docs/images/shipwright.gif)

<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md">中文</a>
  &nbsp; | &nbsp; <a href="#quickstart">Quickstart</a> · <a href="docs/guide.md">User guide</a> · <a href="docs/models-v4.1.md">Models</a> · <a href="docs/operations-v4.md">Operations</a> · <a href="LICENSE">MIT</a>
</p>

# Shipwright

**A self-hosted AI delivery platform built around an all-Rust engine.** Shipwright brings past incidents into code review, turns failing CI jobs into tested patches, and applies your team's release rules on GitHub and GitLab.

| Review with history | Repair with evidence | Release with control |
| --- | --- | --- |
| [Trace affected callers, tests and rollbacks](#review-with-history) | [Inspect the patch and sandbox output](#repair-with-evidence) | [Gate approvals, canaries and rollbacks](#release-with-control) |

## Inside the Rust engine

One compiled binary runs the **API, scheduler, workers and HTTP traffic router** as separate processes. The API accepts webhooks and user actions. The scheduler queues recurring work. Workers claim jobs from PostgreSQL and run them against the repository. The traffic router splits requests between stable and canary versions.

![Next.js and Git providers connect to the Rust API. PostgreSQL coordinates the scheduler and workers. Workers call AI services and Kubernetes.](docs/images/architecture.png)

Start with one worker. Add replicas when independent jobs queue up. Work on the same target stays ordered. The supplied k3s manifests use a single PostgreSQL instance. [Plan worker capacity →](docs/operations-v4.md#scale-workers)

Explore the source · [Axum API](src/main.rs) · [Queue](src/queue.rs) · [Agent](src/coding_agent.rs) · [Traffic router](src/traffic.rs) · [Next.js Portal](frontend/src/app)

## Review with history

A diff shows which lines changed. Shipwright also looks up **who calls the code, which tests cover it, and whether the same files were involved in a rollback**.

![Keyword and embedding matches are merged and reranked. The review agent checks those results and Neo4j graph evidence against the diff.](docs/images/retrieval.png)

Qdrant supplies exact and semantic matches. Shipwright combines rankings, removes duplicate locations and optionally reranks the candidates. Neo4j adds dependency and incident links. Reviewers can follow findings back to the file, line and commit, including any gaps in review coverage.

[Search implementation](src/hybrid.rs) · [Review evidence](src/review_evidence.rs) · [Configure retrieval](docs/models-v4.1.md#retrieval)

## Repair with evidence

The Decision service classifies failures. Repository policy determines which actions can run automatically. A transient failure may need a retry. A regression may need a patch. Ambiguous results go to a maintainer.

![A CI failure can lead to a retry, a sandbox-tested fix request, or human inspection.](docs/images/repair.png)

The agent uses glob, grep and symbol lookup to read the checked-out code. It can edit implementation and tests together, reject stale patch context and run sandbox checks. **The write target depends on the action.**

| Starting point | Where the change goes |
| --- | --- |
| Failed CI job | A separate fix PR or MR when verification succeeds |
| Findings on an open PR or MR | A verified commit pushed to the existing source branch |
| Issue with acceptance criteria | A new branch and a proposed PR or MR |

[Agent tools](src/workspace_tools.rs) · [CI repair](src/healer.rs) · [Check a proposed fix](docs/guide.md#verify-a-fix)

## Release with control

The Decision model estimates risk. Your repository policy sets the approval threshold. Review the commit, artifact digest and current deployment before approving a release.

![Review and approval precede a canary and promotion. Scheduled health checks can trigger rollback to a verified prior artifact.](docs/images/release.png)

Send a fraction of HTTP traffic to a canary and inspect latency and error rates before promotion. Automatic rollback requires an enabled policy, sustained breaches in scheduled checks and a verified previous artifact for that deployment.

[Decision gate](src/decision_gate.rs) · [SLO watchdog](src/slo_watchdog.rs) · [Release checklist](docs/guide.md#release-safely)

## Quickstart

Use a dedicated local PostgreSQL 16 database. Install Rust 1.95 or compatible, Node.js 20, Git, Python 3, OpenSSL and Apache `htpasswd` with bcrypt support. The commands assume your local PostgreSQL role can create databases over the default connection. Run from the repository root. The script migrates the selected database and starts three processes on loopback.

```bash
createdb shipwright_dev
export DATABASE_URL="postgresql:///shipwright_dev"
export CICD_AUTH_SECRET="$(openssl rand -hex 32)"
hash="$(htpasswd -nBC 12 admin | cut -d: -f2)"
: "${hash:?htpasswd failed}"
export CICD_AUTH_USERS_JSON="$(printf '[{"email":"admin@example.test","role":"admin","password_hash":"%s"}]' "$hash")"
scripts/deploy_local.sh
```

In a second terminal, start the Portal.

```bash
curl -fsS http://127.0.0.1:8080/health/ready
cd frontend
npm ci
BACKEND_URL=http://127.0.0.1:8080 npm run dev
```

Open [localhost:3000](http://localhost:3000) and sign in as `admin@example.test` with the password you entered. Keep the same secret for subsequent sessions. No administrator is bundled. See [.env.example](.env.example) for optional settings.

1. [Connect a repository](docs/guide.md#connect-a-repository) and verify webhook delivery and index freshness.
2. [Choose your models](docs/models-v4.1.md). Review and coding support Responses API, Claude Messages and Chat Completions. Configure decision, embedding and reranking services independently.
3. [Run a first review](docs/guide.md#review-a-change) on a practice repository. Kubernetes sandbox jobs and cluster releases require [cluster setup](docs/operations-v4.md#deploy-on-k3s).

<details>
<summary><strong>Run the checks locally</strong></summary>

Install pytest. Use a separate test database role with permission to create temporary databases. Point `DATABASE_URL` at that test instance before running integration tests.

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --features integration -- -D warnings
cargo test --locked --features integration --no-fail-fast -- --test-threads=4
(cd frontend && npm ci && node scripts/test-api.cjs && NEXT_TELEMETRY_DISABLED=1 npm run build)
```

</details>

Released under the [MIT License](LICENSE).
