**English** · [中文](models-v4.1.zh-CN.md) · [Home](../README.md)

# Models and output language

Shipwright routes review, coding, decision, embedding and reranking tasks independently. Administrators manage routes in `/settings#models`. Other users can inspect effective selections. Deployment settings supply endpoints and credentials.

## Choose a model

1. Select a task and service. For review and coding, choose a model ID and API protocol. Fetch the catalog if available or enter the ID directly.
2. Start with automatic protocol selection. Testing a connection sends a sample without repository code and may incur a charge. Testing does not save the change.
3. Save the route to PostgreSQL. New executions use the saved settings. An inference already in progress keeps its configuration. Reload if another administrator saved first.
4. To use the deployment value again, restore defaults for the task and save. Discarding edits affects only unsaved changes.

| Task | Kind | Deployment settings |
| --- | --- | --- |
| Review | `llm` | `SHIPWRIGHT_QWEN_BASE_URL`, `SHIPWRIGHT_QWEN_MODEL`, `SHIPWRIGHT_QWEN_API_KEY` |
| Coding and repair | `llm` | `SHIPWRIGHT_MUSE_BASE_URL`, `SHIPWRIGHT_MUSE_MODEL`, `SHIPWRIGHT_MUSE_API_KEY` |
| Decision | `decision` | `SHIPWRIGHT_DECISION_URL`, `SHIPWRIGHT_DECISION_API_KEY`. Leave `SHIPWRIGHT_DECISION_MODEL` empty for service selection. |
| Embeddings | `embedding` | `SHIPWRIGHT_EMBED_URL`, `SHIPWRIGHT_EMBED_MODEL` |
| Reranking | `rerank` | `SHIPWRIGHT_RERANK_URL`, `SHIPWRIGHT_RERANK_MODEL` |

The built-in embedding and reranking routes reuse `SHIPWRIGHT_MUSE_API_KEY`. Decision, embedding and reranking each require their own compatible service interface.

### Protocol selection and failover

For review and coding, automatic mode tries **Responses API → Claude Messages → Chat Completions** on protocol incompatibility within one service. Pin a protocol for a gateway that accepts only one. Reasoning effort is sent only with Responses. Once a tool session starts, it stays on that protocol and provider.

Authentication failures stop the request. A separately configured repository fallback may handle an initial network error, timeout, rate limit or supported transient server error. Without a fallback those errors return directly. Identical primary and fallback services are never called twice for failover.

**A fallback can receive code, logs and diffs.** Confirm it is authorized to process repository content before selecting it.

## Repository settings

In `/settings#automation`, set global review and coding instructions. Select an individual repository to override prompts, any of the five task routes, release gates or service-level objectives. Unset fields inherit global values. Disable a repository's gate or SLO override and save to restore inheritance for that group.

### Language

- Manual tasks use the Portal language at submission. API clients can send `X-Shipwright-Language` with `en` or `zh`.
- GitHub and GitLab events use the repository override, then the repository default, initially English. Browser settings do not change automatic comments.
- The queue retains language across retries and worker handoffs. User-facing instructions, comments and fix summaries follow it. Code, paths, quotations, logs and structured fields retain their original form. Historical comments are unchanged.

## Retrieval

![Keyword and vector candidates flow into a reranker, while graph relationships reach the reviewer separately.](images/retrieval.png)

Review and release evaluation reuse the query embedding across code, failure and incident searches. Qdrant text and vector queries apply the same project and version filters. Shipwright combines rankings and deduplicates by file and starting line. If one source fails, the other can still provide candidates. If reranking fails, the merged order is retained.

The coding agent's `search_code` tool checks terms and symbols in the current checkout. It may consult indexed paths, but snippets come from the workspace. Local search, glob and grep remain available without embeddings. Decision handles triage and risk assessment separately.

After changing the embedding model, sync each repository from the overview. Keep `SHIPWRIGHT_LEGACY_EMBED_MODEL` set to the original model. Different embedding spaces are searched separately. Repository sync does not re-embed historical failures and incidents.

If the default commit, embedding space and index format match, sync returns `unchanged`. To repair missing external vectors, use `POST /api/v2/repos/{pid}/index?force=true`. This invokes the embedding service again. Old indexes are cleaned up in their original vector space.

## Add a provider

Change an existing model ID in the Portal. Adding a service or rotating credentials requires deployment changes.

```json
[
  {"id":"team_llm","label":"Team gateway","kind":"llm","url":"https://models.example.com/v1"}
]
```

1. Add the entry to `SHIPWRIGHT_MODEL_PROVIDERS_JSON` in [the ConfigMap](../k8s/config.yaml). Preserve existing entries. Use a unique ID of up to 48 lowercase letters, digits or underscores. Supply an API base URL for generation or the full endpoint for a specialist service. Omit credentials, query strings and fragments.
2. In namespace `cicd-platform`, add key `TEAM_LLM` to Secret `shipwright-model-keys`. The API and workers read `SHIPWRIGHT_MODEL_KEY_TEAM_LLM`. Use your secret manager, including for self-hosted providers. Keep keys out of Git, the ConfigMap and the browser.
3. Apply the ConfigMap and Secret. Restart `cicd-control-plane` and `shipwright-worker` and wait for readiness. Running pods retain their old environment.
4. Select the route, test and save. Move all dependent tasks before retiring the old endpoint.

## Usage and verification

Set USD prices per million input and output tokens by `provider/model` in global automation settings. Prices apply prospectively. There is no separate cache discount.

Administrators can filter model usage in `/jobs` by repository and period. Inspect request counts, failures, p95 latency, input, output, cached tokens and estimated cost. Missing values appear as dashes. Protocol attempts and fallback calls count separately. Usage is retained for 90 days.

Task and retrieval calls appear by default. Filter probes, configuration tests and unclassified pre-4.3 calls separately. A single embedding request can batch inputs. A process can reuse service probe results for up to 60 seconds until configuration changes.

Run `(cd frontend && npm ci && node scripts/test-api.cjs)` from the repository root for offline method, routing and polling checks. See [protocol tests](../src/protocol.rs), [service-role tests](../tests/service_roles.rs) and [local checks](../README.md#quickstart).
