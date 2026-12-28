'use client';

import React, { useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Loader2, Network, Save, Search, Sliders } from 'lucide-react';
import { AppShell } from '@/components/shell';
import { Neo4jGraphCanvas } from '@/components/neo4j-graph';
import { api, fmtTime, PolicyConfig } from '@/lib/api';
import { useI18n } from '@/lib/i18n';

export default function MemoryPage() {
  const qc = useQueryClient();
  const { lang, t } = useI18n();
  const [query, setQuery] = useState('');
  const [collection, setCollection] = useState('all');
  const [useRerank, setUseRerank] = useState(true);
  const [searchResult, setSearchResult] = useState<any>(null);
  const [searching, setSearching] = useState(false);

  const [policy, setPolicy] = useState<PolicyConfig | null>(null);
  const [savingPolicy, setSavingPolicy] = useState(false);
  const [msg, setMsg] = useState<{ type: 'ok' | 'err'; text: string } | null>(null);
  // 0 = ALL REPOS cross-repo global view
  const [graphPid, setGraphPid] = useState<number | null>(null);
  const [incOpen, setIncOpen] = useState(false);
  const [incidentRepo, setIncidentRepo] = useState<number>(0);
  const [incTitle, setIncTitle] = useState('');
  const [incRoot, setIncRoot] = useState('');
  const [incRes, setIncRes] = useState('');
  const [incFiles, setIncFiles] = useState('');
  const [savingInc, setSavingInc] = useState(false);

  const { data: reposData } = useQuery({ queryKey: ['repos'], queryFn: () => api.repos() });
  const repos = reposData?.items || [];
  useEffect(() => {
    if (graphPid === null && repos.length > 0) setGraphPid(repos[0].gitlab_project_id);
  }, [repos, graphPid]);

  const { data: stats, refetch } = useQuery({ queryKey: ['memory-stats'], queryFn: () => api.memoryStats() });
  const { data: repoGraph, refetch: refetchGraph } = useQuery({
    queryKey: ['repo-graph', graphPid],
    queryFn: () => api.graphOverview(graphPid && graphPid > 0 ? graphPid : undefined),
    enabled: graphPid !== null,
  });
  const { data: polData } = useQuery({ queryKey: ['policy'], queryFn: () => api.getPolicy() });

  useEffect(() => {
    if (polData) setPolicy(polData);
  }, [polData]);

  useEffect(() => { setSearchResult(null); }, [graphPid]);

  async function handleSearch(e: React.FormEvent) {
    e.preventDefault();
    if (!query.trim()) return;
    setMsg(null);
    setSearchResult(null);
    setSearching(true);
    try {
      const res = await api.memorySearch({ query: query.trim(), collection, gitlab_project_id: graphPid || undefined, top_k: 8, use_rerank: useRerank });
      setSearchResult(res);
    } catch (e: any) {
      setMsg({ type: 'err', text: e.message });
    } finally {
      setSearching(false);
    }
  }

  async function handleSavePolicy(e: React.FormEvent) {
    e.preventDefault();
    if (!policy) return;
    setSavingPolicy(true);
    setMsg(null);
    try {
      const saved = await api.savePolicy(policy);
      setPolicy(saved);
      setMsg({ type: 'ok', text: t('门禁策略已更新并生效。', 'Updated gate policy is active.') });
      qc.invalidateQueries({ queryKey: ['policy'] });
    } catch (e: any) {
      setMsg({ type: 'err', text: e.message });
    } finally {
      setSavingPolicy(false);
    }
  }

  const cols = stats?.collections || {};
  const graph = repoGraph || (graphPid === 0 && stats?.graph) || {};
  const activeIncPid = incidentRepo;

  return (
    <AppShell>
      <div className="space-y-5">
        <div className="sw-panel px-5 py-4 flex flex-wrap items-center justify-between gap-4">
          <div>
            <h1 className="text-xl font-semibold tracking-tight text-[var(--sw-ink)] mt-0.5">
              {t('图谱记忆 & 门禁策略', 'Graph Memory & Gate Policy')}
            </h1>
            <p className="sw-hint mt-1">
              {t('分析代码依赖、查询历史故障并配置审批策略。', 'Inspect dependencies, search incidents and configure approval rules.')}
            </p>
          </div>
          <div className="flex items-center gap-2">
            <button disabled={!repos.length || savingInc} onClick={() => {
              if (!incOpen) setIncidentRepo(graphPid || 0);
              setIncOpen((v) => !v);
            }} className="sw-btn-signal px-3.5 py-2">
              {incOpen ? t('收起事故录入', 'HIDE FORM') : t('+ 录入线上故障复盘', '+ LOG INCIDENT')}
            </button>
            <button onClick={() => { refetch(); if (graphPid !== null) refetchGraph(); }} className="sw-btn-ghost px-3.5 py-2">
              {t('刷新统计', 'REFRESH')}
            </button>
          </div>
        </div>

        {msg && (
          <div
            className={`sticky top-16 z-20 rounded-lg shadow-md bg-[var(--sw-surface)] border px-4 py-2.5 text-sm flex justify-between items-center ${
              msg.type === 'ok'
                ? 'border-emerald-500/40 text-emerald-700 dark:text-emerald-400'
                : 'border-rose-500/40 text-rose-700 dark:text-rose-400'
            }`}
          >
            <span className="min-w-0 break-words" role={msg.type === 'err' ? 'alert' : 'status'}>{msg.text}</span>
            <button aria-label={t('关闭提示', 'Dismiss')} onClick={() => setMsg(null)}>[✕]</button>
          </div>
        )}

        {incOpen && (
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              if (!activeIncPid || !incTitle.trim() || !incRoot.trim()) return;
              setSavingInc(true);
              setMsg(null);
              try {
                const files = incFiles.split(',').map((s) => s.trim()).filter(Boolean);
                await api.recordIncident({
                  gitlab_project_id: activeIncPid,
                  title: incTitle.trim(),
                  summary: `${incTitle.trim()} — ${incRoot.trim()}`,
                  root_cause: incRoot.trim(),
                  resolution: incRes.trim() || t('待补充处理措施', 'Resolution pending'),
                  files,
                });
                setIncTitle('');
                setIncRoot('');
                setIncRes('');
                setIncFiles('');
                setIncOpen(false);
                setMsg({
                  type: 'ok',
                  text: t(
                    '故障已记录，后续审查和发布评估可以参考。',
                    'Incident recorded for future reviews and release checks.'
                  ),
                });
                refetch();
                qc.invalidateQueries({ queryKey: ['repo-graph'] });
                qc.invalidateQueries({ queryKey: ['overview'] });
                qc.invalidateQueries({ queryKey: ['repo-graph'] });
              } catch (err: any) {
                setMsg({ type: 'err', text: err.message });
              } finally {
                setSavingInc(false);
              }
            }}
            className="sw-panel p-4 space-y-3"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <label className="text-sm font-medium" htmlFor="incident-repo">{t('故障所属仓库', 'Incident repository')}</label>
              <select className="sw-field sm:w-80" required id="incident-repo" value={incidentRepo || ''} onChange={e => setIncidentRepo(Number(e.target.value))}>
                <option disabled value="">{t('选择仓库', 'Choose a repository')}</option>
                {repos.map((r: any) => <option key={r.gitlab_project_id} value={r.gitlab_project_id}>{r.path_with_namespace}</option>)}
              </select>
            </div>
            <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
              <div>
                <label className="block sw-kicker mb-1">{t('故障标题 // INCIDENT TITLE', 'INCIDENT TITLE')}</label>
                <input
                  required
                  value={incTitle}
                  onChange={(e) => setIncTitle(e.target.value)}
                  placeholder={t('例如：支付回调幂等失效导致重复扣款', 'e.g. Duplicate charge due to missing idempotency key')}
                  className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)]"
                />
              </div>
              <div>
                <label className="block sw-kicker mb-1">{t('关联文件 (逗号分隔) // AFFECTED FILES', 'AFFECTED FILES (COMMA SEPARATED)')}</label>
                <input
                  value={incFiles}
                  onChange={(e) => setIncFiles(e.target.value)}
                  placeholder="e.g. pricing.py, server.py"
                  className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)]"
                />
              </div>
              <div>
                <label className="block sw-kicker mb-1">{t('根因分析 // ROOT CAUSE', 'ROOT CAUSE')}</label>
                <input
                  required
                  value={incRoot}
                  onChange={(e) => setIncRoot(e.target.value)}
                  placeholder={t('根因说明（将注入未来 MR 审查与门禁证据）', 'Root cause (injected into future MR reviews & risk gates)')}
                  className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)]"
                />
              </div>
              <div>
                <label className="block sw-kicker mb-1">{t('修复与防线约束 // RESOLUTION', 'RESOLUTION / GUARDRAIL')}</label>
                <input
                  value={incRes}
                  onChange={(e) => setIncRes(e.target.value)}
                  placeholder={t('修复方案与长期防范约束', 'Fix applied and guardrail to enforce')}
                  className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)]"
                />
              </div>
            </div>
            <button type="submit" disabled={savingInc || !activeIncPid} className="sw-btn-signal px-4 py-2">
              {savingInc ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
              {t('写入组织记忆飞轮 (NEO4J + QDRANT)', 'INGEST INTO MEMORY FLYWHEEL')}
            </button>
          </form>
        )}

        {/* Metrics Strip */}
        <div className="sw-panel grid grid-cols-2 lg:grid-cols-4 divide-y sm:divide-y-0 sm:divide-x divide-[var(--sw-line)]">
          <div className="p-4">
            <div className="sw-kicker">QDRANT // CODE</div>
            <div className="font-mono text-2xl font-light tabular-nums text-[var(--sw-ink)] mt-1">{cols.code?.points_count ?? 0}</div>
            <div className="font-mono text-[10px] text-[var(--sw-muted)]">{cols.code?.name || 'byrag_cicd_code'}</div>
          </div>
          <div className="p-4">
            <div className="sw-kicker">QDRANT // CI HEALS</div>
            <div className="font-mono text-2xl font-light tabular-nums text-[var(--sw-ink)] mt-1">{cols.failures?.points_count ?? 0}</div>
            <div className="font-mono text-[10px] text-[var(--sw-muted)]">{cols.failures?.name || 'byrag_cicd_failures'}</div>
          </div>
          <div className="p-4">
            <div className="sw-kicker">QDRANT // INCIDENTS</div>
            <div className="font-mono text-2xl font-light tabular-nums text-[#ff4d00] mt-1">{cols.incidents?.points_count ?? 0}</div>
            <div className="font-mono text-[10px] text-[var(--sw-muted)]">{cols.incidents?.name || 'byrag_cicd_incidents'}</div>
          </div>
          <div className="p-4">
            <div className="sw-kicker">NEO4J 5 // TOPOLOGY</div>
            <div className="font-mono text-2xl font-light tabular-nums text-[var(--sw-ink)] mt-1">{graph.total_nodes ?? 0}N / {graph.total_edges ?? 0}E</div>
            <div className="font-mono text-[10px] text-[var(--sw-muted)]">CODE={graph.code_nodes ?? 0} · EVENTS={graph.event_nodes ?? 0}</div>
          </div>
        </div>

        {/* Neo4j Schematic */}
        <section className="sw-panel">
          <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-2 font-mono text-[11px] font-semibold text-[var(--sw-ink)]">
              <Network className="h-3.5 w-3.5 text-[#ff4d00]" />
              <span>{t('NEO4J 5 代码依赖与事故拓扑图谱', 'NEO4J 5 DEPENDENCY & INCIDENT SCHEMATIC')}</span>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              {repos.map((r: any) => (
                <button
                  key={r.gitlab_project_id}
                  disabled={searching} onClick={() => setGraphPid(r.gitlab_project_id)}
                  className={`px-2 py-0.5 font-mono text-[10px] border transition-colors ${
                    graphPid === r.gitlab_project_id
                      ? 'border-[#ff4d00] bg-[#ff4d00]/15 text-[var(--sw-ink)] font-semibold'
                      : 'border-[var(--sw-line)] text-[var(--sw-muted)] hover:text-[var(--sw-ink)]'
                  }`}
                >
                  {r.path_with_namespace}
                </button>
              ))}
              {repos.length > 1 && (
                <button
                  disabled={searching} onClick={() => setGraphPid(0)}
                  className={`px-2 py-0.5 font-mono text-[10px] border transition-colors ${
                    graphPid === 0
                      ? 'border-[#ff4d00] bg-[#ff4d00]/15 text-[var(--sw-ink)] font-semibold'
                      : 'border-[var(--sw-line)] text-[var(--sw-muted)] hover:text-[var(--sw-ink)]'
                  }`}
                >
                  {t('跨仓库全局', 'ALL REPOS')}
                </button>
              )}
            </div>
          </div>
          <div className="p-4">
            <Neo4jGraphCanvas nodes={graph.nodes || []} edges={graph.edges || []} />
          </div>
        </section>

        <div className="grid grid-cols-1 xl:grid-cols-12 gap-5">
          {/* Hybrid Search */}
          <div className="xl:col-span-7 sw-panel">
            <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center gap-2 font-mono text-[11px] font-semibold text-[var(--sw-ink)]">
              <Search className="h-3.5 w-3.5 text-[#ff4d00]" />
              <span className="break-all">{t('混合检索与重排', 'Hybrid search and reranking')} · {repos.find((r: any) => r.gitlab_project_id === graphPid)?.path_with_namespace || t('全部仓库', 'All repositories')}</span>
            </div>
            <div className="p-4 space-y-4">
              <form onSubmit={handleSearch} className="flex flex-wrap gap-2">
                <input
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  className="flex-1 min-w-[200px] rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)] focus:outline-none focus:border-[#ff4d00]"
                  placeholder={t('输入报错栈、模块名或线上故障现象检索历史记忆...', 'Search error stack, symbol, or historical incident...')}
                />
                <select
                  value={collection}
                  onChange={(e) => setCollection(e.target.value)}
                  className="rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)]"
                >
                  <option value="all">{t('全部集合', 'ALL')}</option>
                  <option value="code">{t('代码库', 'CODE')}</option>
                  <option value="failures">{t('CI 自愈库', 'FAILURES')}</option>
                  <option value="incidents">{t('事故记忆库', 'INCIDENTS')}</option>
                </select>
                <label className="inline-flex items-center gap-1.5 font-mono text-[11px] text-[var(--sw-muted)] px-2">
                  <input type="checkbox" className="accent-[#ff4d00]" checked={useRerank} onChange={(e) => setUseRerank(e.target.checked)} />
                  RERANK
                </label>
                <button type="submit" disabled={searching || !query.trim()} className="sw-btn-signal px-4 py-2">
                  {searching && <Loader2 className="h-3.5 w-3.5 animate-spin" />} {t('检索', 'SEARCH')}
                </button>
              </form>

              {searchResult && (
                <div className="border border-[var(--sw-line)] divide-y divide-[var(--sw-line)]">
                  {!searchResult.hits?.length && <p className="sw-hint p-4" role="status">{t('未找到匹配结果，请换个关键词或仓库。', 'No matches. Try a different query or repository.')}</p>}
                  {useRerank && searchResult.hits?.length > 1 && searchResult.reranked === false && <p className="sw-hint p-3">{t('重排不可用，当前显示检索顺序。', 'Reranking unavailable. Showing retrieval order.')}</p>}
                  {(searchResult.hits || []).map((h: any, idx: number) => (
                    <div key={idx} className="p-3 bg-[var(--sw-recess)]/50 space-y-1">
                      <div className="flex flex-wrap gap-1 items-center justify-between font-mono text-[11px] break-all">
                        <span className="font-semibold text-[var(--sw-ink)]">
                          <span className="text-[#ff4d00] mr-1.5">[{h.collection}]</span>
                          {h.path || h.title || h.project_path} {h.start_line && `L${h.start_line}–${h.end_line||h.start_line}`}
                        </span>
                        <span className="text-emerald-500 text-[10px]">
                          {h.retrieval==='hybrid'?t('关键词 + 向量','Keyword + vector'):h.retrieval==='keyword'?t('关键词','Keyword'):t('向量','Vector')}
                          {typeof h.vector_score==='number' && ` ${h.vector_score.toFixed(3)}`}
                          {searchResult.reranked && ` · RERANK ${h.rerank_score}`}
                        </span>
                      </div>
                      <pre className="text-[11px] font-mono text-[var(--sw-muted)] whitespace-pre-wrap line-clamp-3">{h.text || h.summary}</pre>
                    </div>
                  ))}
                </div>
              )}

              <div className="pt-3 border-t border-[var(--sw-line)] space-y-2">
                <div className="sw-kicker">{t('已沉淀的组织记忆台账', 'INGESTED MEMORY LEDGER')}</div>
                <div className="border border-[var(--sw-line)] divide-y divide-[var(--sw-line)]">
                  {[...(stats?.recent_incidents || []), ...(stats?.recent_ci_fixes || [])].slice(0, 6).map((m: any) => (
                    <div key={m.id} className="px-3 py-2 flex items-center justify-between gap-2 font-mono text-[11px]">
                      <div className="min-w-0 truncate">
                        <span className={`px-1.5 py-0.5 text-[9px] uppercase mr-2 ${m.kind === 'incident' ? 'border border-[#ff4d00]/50 text-[#ff4d00]' : 'border border-[var(--sw-line)] text-[var(--sw-muted)]'}`}>
                          {m.kind}
                        </span>
                        <span className="text-[var(--sw-ink)]">{m.title}</span>
                      </div>
                      <span className="text-[10px] text-[var(--sw-muted)] shrink-0">{fmtTime(m.created_at, lang)}</span>
                    </div>
                  ))}
                </div>
              </div>
            </div>
          </div>

          {/* Policy Sliders */}
          <form onSubmit={handleSavePolicy} className="xl:col-span-5 sw-panel self-start">
            <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center gap-2 font-mono text-[11px] font-semibold text-[var(--sw-ink)]">
              <Sliders className="h-3.5 w-3.5 text-[#ff4d00]" />
              <span>{t('门禁策略', 'Approval policy')}</span>
            </div>
            {policy && (
              <div className="p-4 space-y-4 font-mono text-xs">
                <div>
                  <div className="flex justify-between mb-1">
                    <span className="text-[var(--sw-muted)]">{t('自动放行最低安全置信度', 'AUTO_DEPLOY_MIN_CONFIDENCE')}</span>
                    <span className="text-[var(--sw-ink)] font-semibold">{Math.round(policy.auto_deploy_min_confidence * 100)}%</span>
                  </div>
                  <input
                    type="range"
                    min="0.50"
                    max="0.98"
                    step="0.01"
                    value={policy.auto_deploy_min_confidence}
                    onChange={(e) => setPolicy({ ...policy, auto_deploy_min_confidence: Number(e.target.value) })}
                    className="w-full accent-[#ff4d00]"
                  />
                </div>
                <div>
                  <div className="flex justify-between mb-1">
                    <span className="text-[var(--sw-muted)]">{t('触发人工审批概率阈值', 'HUMAN_APPROVAL_THRESHOLD')}</span>
                    <span className="text-[var(--sw-ink)] font-semibold">{Math.round(policy.human_approval_threshold * 100)}%</span>
                  </div>
                  <input
                    type="range"
                    min="0.20"
                    max="0.95"
                    step="0.01"
                    value={policy.human_approval_threshold}
                    onChange={(e) => setPolicy({ ...policy, human_approval_threshold: Number(e.target.value) })}
                    className="w-full accent-[#ff4d00]"
                  />
                </div>

                <div className="border border-[var(--sw-line)] divide-y divide-[var(--sw-line)]">
                  {[
                    { key: 'require_prod_approval', zh: '生产环境强制人工审批', en: 'Require human approval for production' },
                    { key: 'block_on_failed_ci', zh: 'CI 失败时硬阻断发布', en: 'Hard-block release when CI fails' },
                    { key: 'auto_preview_mr', zh: 'MR 打开自动拉起 k3s Preview', en: 'Auto-deploy ephemeral k3s Preview per MR' },
                    { key: 'auto_retry_flake', zh: 'infra_flake 自动重试 CI Job', en: 'Auto-retry transient infra_flake CI jobs' },
                    { key: 'auto_heal_regression', zh: '自动修复代码回归', en: 'Automatically fix regressions' },
                  ].map((item) => (
                    <label key={item.key} className="flex items-center justify-between px-3 py-2.5 bg-[var(--sw-recess)]/50 cursor-pointer font-sans text-xs">
                      <span className="text-[var(--sw-ink)]">{lang === 'en' ? item.en : item.zh}</span>
                      <input
                        type="checkbox"
                        className="accent-[#ff4d00] h-3.5 w-3.5"
                        checked={Boolean((policy as any)[item.key])}
                        onChange={(e) => setPolicy({ ...policy, [item.key]: e.target.checked })}
                      />
                    </label>
                  ))}
                </div>

                <button type="submit" disabled={savingPolicy} className="w-full sw-btn-signal py-2.5">
                  {savingPolicy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Save className="h-3.5 w-3.5" />}
                  {t('保存门禁策略', 'SAVE POLICY')}
                </button>
              </div>
            )}
          </form>
        </div>
      </div>
    </AppShell>
  );
}
