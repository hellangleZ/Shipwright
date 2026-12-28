**English** · [中文](guide.zh-CN.md) · [Home](../README.md)

# Using Shipwright

Start with an existing review in a practice repository. You can inspect the evidence without starting a model request or changing a branch. In the Portal, GitHub pull requests and GitLab merge requests share the reviews page.

| Task | Portal path | What to check |
| --- | --- | --- |
| Inspect a finding | `/reviews` | Current commit, source lines and coverage |
| Find related code | `/memory` | Indexed commit, paths and matching tests |
| Follow a job | `/jobs` | Tool calls, tests, writes and final state |
| Configure automation | `/settings` | Repository scope, permissions and prompts |
| Check a rollout | `/releases` | Environment, image digest, health and rollback target |

## Connect a repository

For a local installation, follow the [quickstart](../README.md#quickstart). The API requires a random `CICD_AUTH_SECRET` of at least 32 bytes. Supply local accounts in `CICD_AUTH_USERS_JSON` as an array of objects with `email`, bcrypt `password_hash` and `role`. There is no built-in administrator.

Before enabling automation, confirm which services may process code and logs. Review permissions for posting comments, retrying jobs, pushing changes and creating previews.

- **GitLab** — Open the repository connection dialog on the overview page, verify the project namespace and connect the project.
- **GitHub** — In Settings, add a code source with the API base URL, a repository-scoped token and a separate webhook secret. Enter `owner/repo` and connect. GitHub must be able to reach the webhook over HTTPS.

In the overview, verify both the webhook and the indexed commit. Check event deliveries on the Git provider if events are missing. If the default branch has advanced, sync the index and inspect the job.

## Review a change

1. Match the repository, request number and head SHA with the provider. A branch name alone cannot identify the reviewed version.
2. Open the full diff at the reported path. Trace a concrete input through the caller and the changed code. For example, a refund guard using `amount < 0` still accepts zero. Check whether the caller rejects zero first.
3. Inspect the tests. For a positive-only amount, cover negative, zero and positive values. If coverage is incomplete, open the list of unreviewed files and inspect them or split the change.
4. Record the reasoning for accepting or dismissing a finding. Re-run review after the head changes.

**Starting a review calls a model and may publish a comment and check status.** If publication fails, inspect the provider first. Retry only the failed writes while the commit still matches.

## Find code and diagnose CI

Search by identifier or describe the symptom. Enable reranking to compare candidate snippets. The index follows the default branch, so confirm every match in the target checkout. If reranking is unavailable, results retain their merged order.

In CI repair, select the pipeline for the exact commit and check its jobs. Compare the log with prior failures. A timeout may be transient, while a repeatable assertion failure may require a patch. Starting repair can retry the job, open a separate fix request or ask for intervention. Verify the new provider-side CI result.

## Verify a fix

**On an existing review**, the repair action can push directly to the request's source branch. Get the branch owner's permission first. Confirm that the latest review still applies. Inspect the job's file reads, patch and tests, then compare the new remote SHA with the follow-up review and CI. If the push succeeded but review did not, review the new commit instead of pushing again. Resolve conflicts and satisfy approval requirements before merging.

**For a new issue**, choose the repository and verify the target branch. Specify the current behavior, smallest desired change, acceptance criteria and constraints. A useful request might ask the agent to reject nonpositive refunds using the existing error format, keep valid refunds unchanged and add tests for all three boundaries. The agent attempts to create a branch, verify changes and open a PR or MR. If only the push is confirmed, look for an existing request before retrying.

### Workspace and sandbox limits

- Glob, text, regex and symbol search work on the checkout. Declaration, indentation and brace matching approximate symbol ranges. Check the full diff after the last edit and rerun tests.
- Search skips binary files and files larger than 2 MiB. Text patches support additions and edits up to 128 KiB per patch. Leave moves, deletions and mode changes to a maintainer.
- Cluster sandbox jobs use text snapshots up to 750,000 raw bytes and 800,000 encoded bytes. Select test images and commands in Settings. Use project CI for complex builds, private dependencies and larger workspaces.

## Set team rules

Use [Models and language](models-v4.1.md) to select providers, output language and repository instructions. Review repository access under members and permissions. Review, merge, staging, production and rollback permissions are checked separately. Configure sign-in and Feishu notifications under login and notifications.

## Release safely

1. Select the repository, staging environment and commit. Check CI, image, port and health path. **Evaluating the gate and deploying can change the live environment.** Use a preview first when available. Verify business behavior after readiness.
2. For production, confirm the requested artifact digest and current live revision. Pending approval does not execute the action. Recheck the baseline and resubmit expired requests.
3. With a stable version available, direct 1–99% of ordinary HTTP requests to a canary. Both initial traffic splitting and promotion pass through release gates. Abort on unhealthy latency or errors. The router has an 8 MiB request limit, a 90-second upstream timeout and no WebSocket support.
4. Confirm the active revision and verified rollback target. A manual SLO check reads metrics. Only scheduled checks accumulate consecutive breaches. Production and automatic rollback require an available prior artifact from the same deployment.

## Resolve an uncertain result

| Signal | Action |
| --- | --- |
| Request updated | Compare the SHA and review the new commit. |
| Gate blocked | Resolve failed checks and findings, then check permissions. |
| External write uncertain | Compare job events with provider or cluster state. Have an administrator record the evidence. Reconciliation does not rerun the task. |
| No verified artifact | Check historical images and deployment records with the release owner. |

[Local checks](../README.md#quickstart) · [Cluster operations](operations-v4.md)
