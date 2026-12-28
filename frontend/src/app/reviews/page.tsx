'use client';

import React, { useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Code2,
  Cpu,
  ExternalLink,
  GitBranch,
  GitMerge,
  GitPullRequest,
  Loader2,
  Play,
  RefreshCw,
  Terminal,
  Wrench,
  XCircle,
} from 'lucide-react';
import { AppShell } from '@/components/shell';
import { api, fmtTime, statusLabel, statusPill } from '@/lib/api';
import { useI18n } from '@/lib/i18n';
import { useJobTracker } from '@/lib/use-job-tracker';

function AgentFlightRecorder({ fix }: { fix: any }) {
  const { t } = useI18n();
  if (!fix) return null;
  const isErr = fix.status === 'failed';
  return (
    <div
      className={`border ${
        isErr ? 'border-rose-500/45 bg-[#19090b]' : 'border-[var(--sw-line)] bg-[#060608]'
      } text-[13px]`}
    >
      <div
        className={`px-3 py-1.5 border-b ${
          isErr ? 'border-rose-500/30 text-rose-400' : 'border-[#1f1f24] text-zinc-300'
        } flex flex-wrap items-center justify-between gap-2`}
      >
        <span className="flex items-center gap-2 font-semibold">
          <span className={`h-1.5 w-1.5 rounded-[1px] ${isErr ? 'bg-rose-500' : 'bg-[#ff4d00]'}`} />
          {isErr
            ? t('修复未完成', 'Fix incomplete')
            : [t('修复记录', 'Fix details'), fix.model, fix.api, fix.reasoning_effort].filter(Boolean).join(' · ')}
        </span>
        {fix.turns && (
          <span className="text-[10px] text-zinc-400 tabular-nums">
            {fix.turns} TURNS · KV_CACHE={fix.cached_tokens ?? 0} TOK{fix.duration_ms ? ` · ${(fix.duration_ms / 1000).toFixed(1)}s` : ''}
          </span>
        )}
      </div>

      <div className="p-3 space-y-2">
        {fix.error && <div className="text-rose-400 break-all">ERR: {fix.error}</div>}
        {fix.test_command && <div className="font-mono text-xs break-all">{t('已验证','Verified')} · {fix.test_command}</div>}
        {fix.recheck && fix.recheck!=='completed' && <p className="text-amber-400">{t('修复已推送，复审尚未完成。请核对新提交后重新审查。','Fix pushed. Check the new commit and rerun the incomplete review.')}</p>}
        {fix.comment==='failed' && <p className="text-amber-400">{t('修复已推送，未确认评论送达。','Fix pushed. Comment delivery is unconfirmed.')}</p>}
        {fix.summary && <div className="text-zinc-200">{fix.summary}</div>}
        {Array.isArray(fix.trace) && fix.trace.length > 0 && (
          <div className="border-t border-[#1c1c21] pt-2 grid grid-cols-1 sm:grid-cols-2 gap-1 text-[10px]">
            {fix.trace.slice(0, 16).map((t: any, idx: number) => (
              <div key={idx} className="flex items-center justify-between gap-2 px-2 py-0.5 bg-[#0c0c0f] border border-[#1a1a1f]">
                <span className="truncate text-zinc-300">
                  <span className="text-[#ff4d00] mr-1.5">T{String(t.turn).padStart(2, '0')}</span>
                  <span className="text-zinc-100 font-semibold">{t.tool}</span>
                  {t.args ? <span className="text-zinc-500">({t.args})</span> : null}
                </span>
                <span className={t.ok ? 'text-emerald-400 shrink-0' : 'text-rose-400 shrink-0'}>
                  {t.ok ? 'OK' : 'ERR'}{t.ms !== undefined ? ` ${t.ms}ms` : ''}
                </span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}

function PipelineChecks({pid,runId,disabled,onHeal,existing}:{pid:number;runId:number;disabled:boolean;onHeal:(id:number)=>void;existing:any}) {
  const { t } = useI18n();
  const [expanded,setExpanded]=useState(false);
  const jobs=useQuery({queryKey:['pipeline-jobs',pid,runId],queryFn:()=>api.pipelineJobs(pid,runId),enabled:expanded,retry:false,staleTime:15000});
  return <div className="min-w-0 max-w-full text-xs space-y-2">
    <div className="flex flex-wrap items-center gap-2">
      {existing?.fix_mr_url && <a href={existing.fix_mr_url} target="_blank" rel="noreferrer" className="underline">MR !{existing.fix_mr_iid}</a>}
      <button className="sw-btn-ghost px-2 py-1.5" aria-expanded={expanded} onClick={()=>setExpanded(!expanded)}>
        {expanded?t('收起','Hide'):t('检查任务','Check jobs')}
      </button>
    </div>
    {expanded && (jobs.isError?<button onClick={()=>jobs.refetch()} className="underline">{t('读取失败，重试','Unavailable. Retry')}</button>
      : jobs.isFetching?<span>{t('正在检查…','Checking…')}</span>
      : jobs.data?.healable?jobs.data.failed_jobs.map(job=><div key={job.id} className="flex flex-wrap items-center gap-2">
        <span className="break-all">{job.name || '#'+job.id}</span>
        <button disabled={disabled} className="sw-btn-signal px-2.5 py-1.5" onClick={()=>onHeal(job.id)}>
          <Wrench size={13}/>{existing?t('重跑自愈','Re-heal'):t('自愈','Heal')}
        </button></div>):<span>{t('暂无失败任务','No failed jobs')}</span>)}
  </div>
}

export default function ReviewsPage() {
  const qc = useQueryClient();
  const { lang, t } = useI18n();
  const [selectedPid, setSelectedPid] = useState<number | null>(null);
  const [tab, setTab] = useState<'mr' | 'healer' | 'issue'>('mr');
  const [busy, setBusy] = useState<string | null>(null);
  const [msg, setMsg] = useState<{ type: 'ok' | 'err'; text: string } | null>(null);
  const [page,setPage]=useState(1);
  type IssueDraft={title:string;description:string};
  const [drafts,setDrafts]=useState<Record<number,IssueDraft>>({});
  const draft=drafts[selectedPid??0]??{title:'',description:''};
  const {title:issueTitle,description:issueDesc}=draft;
  function updateDraft(update:Partial<IssueDraft>){
    if(selectedPid) setDrafts(prev=>({...prev,[selectedPid]:{...draft,...update}}));
  }
  const [showAllMrs, setShowAllMrs] = useState(false);
  const [detailId, setDetailId] = useState<string | null>(null);
  const { track, pending } = useJobTracker(setMsg);
  const [conflictDiag, setConflictDiag] = useState<Record<string, any>>({});

  const { data: reposData } = useQuery({ queryKey: ['repos'], queryFn: () => api.repos() });
  const repos = reposData?.items || [];
  const issueRepo=repos.find(r=>r.gitlab_project_id===selectedPid);

  useEffect(() => {
    if (!selectedPid && repos.length > 0) setSelectedPid(repos[0].gitlab_project_id);
  }, [repos, selectedPid]);

  const { data: mrsData, isError: mrsError, refetch: refetchMrs } = useQuery({
    queryKey: ['repo-mrs', selectedPid,page,showAllMrs],
    queryFn: () => api.repoMrs(selectedPid!,page,showAllMrs),
    enabled: !!selectedPid && tab === 'mr',
  });

  const { data: pipesData, isError: pipesError, refetch: refetchPipes } = useQuery({
    queryKey: ['repo-pipelines', selectedPid],
    queryFn: () => api.repoPipelines(selectedPid!),
    enabled: !!selectedPid && tab === 'healer',
  });

  const { data: reviewsData, isError: reviewsError, refetch: refetchReviews } = useQuery({
    queryKey: ['reviews', selectedPid],
    queryFn: () => api.reviews(selectedPid || undefined),
    enabled: !!selectedPid && tab === 'mr',
    refetchInterval: (query) => query.state.data?.items.some((v: any) => ['running', 'fixing'].includes(v.status)) ? 3000 : 30000,
  });

  const { data: healsData, isError: healsError, refetch: refetchHeals } = useQuery({
    queryKey: ['heals', selectedPid],
    queryFn: () => api.heals(selectedPid || undefined),
    enabled: !!selectedPid && tab === 'healer',
    refetchInterval: (query) => query.state.data?.items.some((v: any) => v.status === 'running') ? 3000 : 30000,
  });

  const selected = tab === 'issue' ? undefined : (tab === 'mr' ? reviewsData : healsData)?.items.find((item: any) => item.id === detailId);
  const { data: details, isError: detailError } = useQuery({
    queryKey: ['delivery-detail', tab, detailId, selected?.updated_at],
    enabled: !!selected,
    queryFn: () => tab === 'mr' ? api.review(detailId!) : api.heal(detailId!),
  });
  function detailButton(id: string) {
    return <button type="button" className="sw-btn-ghost px-3 py-1.5 text-[11px]" onClick={() => setDetailId(id === detailId ? null : id)}>
      {id !== detailId ? t('查看详情', 'SHOW DETAILS') : detailError ? t('获取失败，点此收起', 'UNAVAILABLE') : details ? t('收起详情', 'HIDE DETAILS') : t('读取中…', 'LOADING…')}
    </button>;
  }

  async function run(key: string, fn: () => Promise<string>) {
    if (busy) return;
    setBusy(key);
    setMsg(null);
    try {
      setMsg({ type: 'ok', text: await fn() });
    } catch (e: any) {
      setMsg({ type: 'err', text: e.message });
    } finally {
      setBusy(null);
    }
  }

  return (
    <AppShell>
      <div className="space-y-5">
        <div className="sw-panel px-5 py-4 flex flex-wrap items-center justify-between gap-4">
          <div>
            <h1 className="text-xl font-semibold tracking-tight text-[var(--sw-ink)] mt-0.5">
              {t('审查与自愈', 'Reviews & CI')}
            </h1>
            <p className="sw-hint mt-1">
              {t('手动任务将使用简体中文生成审查说明和 MR 评论。', 'Manual tasks generate review summaries and MR comments in English.')}
            </p>
          </div>
          {selectedPid && (
            <button
              disabled={!!busy}
              onClick={() =>
                run('index', async () => {
                  const res = await api.indexRepo(selectedPid,true);
                  qc.invalidateQueries({ queryKey: ['repos'] });
                  return t(`已同步 ${res.chunks_indexed} 个代码片段。`, `Indexed ${res.chunks_indexed} code fragments.`);
                })
              }
              className="sw-btn-ghost px-3.5 py-2"
            >
              {busy === 'index' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
              {t('重建代码图谱索引', 'REBUILD INDEX')}
            </button>
          )}
        </div>

        {((tab === 'mr' && (mrsError || reviewsError)) || (tab === 'healer' && (pipesError || healsError))) &&
          <p role="alert" className="sw-hint">{t('部分数据加载失败，请检查代码源连接并刷新。', 'Some data could not be loaded. Check the Git connection and refresh.')}</p>}
        {msg && (
          <div
            className={`sticky top-16 z-20 rounded-lg shadow-md bg-[var(--sw-surface)] border px-4 py-2.5 text-sm flex justify-between items-center ${
              msg.type === 'ok'
                ? 'border-emerald-500/40 text-emerald-700 dark:text-emerald-400'
                : 'border-rose-500/40 text-rose-700 dark:text-rose-400'
            }`}
          >
            <span className="min-w-0 break-words" role={msg.type === 'err' ? 'alert' : 'status'}>{msg.text}</span>
            <button aria-label={t('关闭提示', 'Dismiss')} onClick={() => setMsg(null)} className="ml-4">[✕]</button>
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex flex-wrap gap-1.5">
            {reposData && repos.length === 0 && <a href="/feed" className="sw-hint underline">{t('接入仓库后即可开始审查', 'Connect a repository to start reviewing')}</a>}
            {repos.map((r: any) => (
              <button
                key={r.gitlab_project_id}
                disabled={!!busy}
                onClick={() => { setSelectedPid(r.gitlab_project_id); setPage(1);setDetailId(null); setMsg(null); }}
                className={`inline-flex items-center gap-2 border px-3 py-1.5 font-mono text-xs transition-colors ${
                  selectedPid === r.gitlab_project_id
                    ? 'border-[#ff4d00] bg-[#ff4d00]/10 text-[var(--sw-ink)] font-semibold'
                    : 'border-[var(--sw-line)] bg-[var(--sw-surface)] text-[var(--sw-muted)] hover:text-[var(--sw-ink)]'
                }`}
              >
                <GitBranch className="h-3 w-3 text-[#ff4d00]" />
                <span>{r.path_with_namespace}</span>
              </button>
            ))}
          </div>

          <div className="inline-flex border border-[var(--sw-line)] bg-[var(--sw-surface)] divide-x divide-[var(--sw-line)]">
            {[
              { id: 'mr', label: t('MR 审查', 'MR AUDIT'), icon: GitPullRequest },
              { id: 'healer', label: t('CI 自愈', 'CI HEAL'), icon: Wrench },
              { id: 'issue', label: 'ISSUE → PR', icon: Code2 },
            ].map((item) => {
              const Icon = item.icon;
              const active = tab === item.id;
              return (
                <button
                  key={item.id}
                  disabled={!!busy}
                  onClick={() => { setTab(item.id as any); setDetailId(null); setMsg(null); }}
                  className={`inline-flex items-center gap-1.5 px-3.5 py-1.5 text-[13px] uppercase transition-colors ${
                    active ? 'bg-[var(--sw-ink)] text-[var(--sw-bg)] font-semibold' : 'text-[var(--sw-muted)] hover:text-[var(--sw-ink)]'
                  }`}
                >
                  <Icon className="h-3 w-3" /> {item.label}
                </button>
              );
            })}
          </div>
        </div>

        {/* TAB 1: MR AUDIT */}
        {tab === 'mr' && (
          <div className="grid grid-cols-1 xl:grid-cols-12 gap-5">
            <div className="xl:col-span-4 sw-panel self-start">
              <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center justify-between gap-2">
                <span className="sw-kicker">{t('合并请求', 'Merge requests')}</span>
                <div className="flex items-center gap-2">
                  <button
                    onClick={() => {setPage(1);setShowAllMrs((v) => !v)}}
                    className="text-xs border border-[var(--sw-line)] px-1.5 py-0.5 text-[var(--sw-muted)] hover:text-[var(--sw-ink)]"
                  >
                    {showAllMrs ? t('全部', 'ALL') : t('仅开放', 'OPEN ONLY')}
                  </button>
                  <button onClick={() => { refetchMrs(); refetchReviews(); }} className="text-xs text-[var(--sw-muted)] hover:text-[#ff4d00]">
                    {t('刷新', 'REFRESH')}
                  </button>
                </div>
              </div>
              <div className="divide-y divide-[var(--sw-line)]">
                {(page>1 || mrsData?.has_more) && <div className="flex justify-between p-3 text-xs items-center">
                  <button className="sw-btn-ghost px-2 py-1" disabled={page===1||!!busy} onClick={()=>setPage(page-1)}>{t('上一页','Previous')}</button>
                  <span>{page}</span>
                  <button className="sw-btn-ghost px-2 py-1" disabled={!mrsData?.has_more||!!busy} onClick={()=>setPage(page+1)}>{t('下一页','Next')}</button>
                </div>}
                {(mrsData?.items || [])
                  .filter((mr: any) => showAllMrs || mr.state === 'opened')
                  .map((mr: any) => (
                    <div key={mr.iid} className="p-3.5 flex items-start justify-between gap-3 hover:bg-[var(--sw-recess)]/60 transition-colors">
                      <div className="min-w-0">
                        <a href={mr.web_url} target="_blank" rel="noreferrer" className="text-xs font-medium text-[var(--sw-ink)] hover:text-[#ff4d00] flex items-center gap-1">
                          <span className="font-mono text-[#ff4d00]">!{mr.iid}</span>
                          <span className="truncate">{mr.title}</span>
                          <ExternalLink className="h-3 w-3 shrink-0 text-[var(--sw-muted)]" />
                        </a>
                        <div className="text-xs break-words text-[var(--sw-muted)] mt-1">
                          {mr.source_branch} → {mr.target_branch} · {mr.state.toUpperCase()}
                        </div>
                      </div>
                      <button
                        disabled={!!busy || pending(`mr-${selectedPid}-${mr.iid}`) || mr.state !== 'opened'}
                        onClick={() =>
                          run(`mr-${mr.iid}`, async () => {
                            track(await api.triggerReview(selectedPid!, mr.iid, true, true), `mr-${selectedPid}-${mr.iid}`);

                            return t(
                              `已提交 MR !${mr.iid} 审查任务，页面将自动刷新。`,
                              `Review queued for MR !${mr.iid}. Results refresh automatically.`
                            );
                          })
                        }
                        className="sw-btn-ink px-2.5 py-1.5 shrink-0"
                      >
                        {busy === `mr-${mr.iid}` ? <Loader2 className="h-3 w-3 animate-spin" /> : <Cpu className="h-3 w-3" />}
                        {t('审查', 'AUDIT')}
                      </button>
                    </div>
                  ))}
              </div>
            </div>

            <div className="xl:col-span-8 space-y-4">
              {(reviewsData?.items || []).map((row: any) => {
                const rev = details?.id === row.id ? details : row;
                const dec = rev.decision || {};
                const coverage=dec.coverage??row.coverage;
                const failures=Object.entries(dec.writeback??row.writeback??{}).filter(([,state])=>state!=='sent').map(([key])=>key);
                const latest=reviewsData?.items.find((item:any)=>item.mr_iid===row.mr_iid)?.id===row.id;
                const graph = rev.impact?.graph || {};
                const findings = rev.findings || [];
                const glMr = (mrsData?.items || []).find((m: any) => m.iid === rev.mr_iid);
                const fixPending = pending(`fix-${rev.id}`);
                const outdated = !!glMr?.sha && glMr.sha !== rev.commit_sha;
                const mrOpen = !['merged', 'closed'].includes(rev.verdict) && (!glMr || glMr.state === 'opened');
                return (
                  <div key={rev.id} className="sw-panel">
                    <div className="px-4 py-3 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex flex-wrap items-start justify-between gap-3">
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-mono text-sm font-semibold text-[#ff4d00]">!{rev.mr_iid}</span>
                          <span className="font-semibold text-sm text-[var(--sw-ink)]">{rev.title}</span>
                          {rev.status === 'running' ? (
                            <span className="inline-flex items-center gap-1.5 border border-amber-500/40 bg-amber-500/10 text-amber-400 px-2 py-0.5 text-xs">
                              <Loader2 className="h-3 w-3 animate-spin" /> {t('审查中…', 'Reviewing…')}
                            </span>
                          ) : rev.status === 'fixing' ? (
                            <span className="inline-flex items-center gap-1.5 border border-[#ff4d00]/50 bg-[#ff4d00]/15 text-[#ff4d00] px-2 py-0.5 text-xs">
                              <Loader2 className="h-3 w-3 animate-spin" /> {t('修复中…', 'Fixing…')}
                            </span>
                          ) : (
                            <span className={`px-2 py-0.5 text-xs ${statusPill(rev.status === 'completed' ? rev.verdict : rev.status)}`}>
                              {statusLabel(rev.status === 'completed' ? rev.verdict : rev.status, lang)}
                            </span>
                          )}
                        </div>
                        <div className="text-xs break-words text-[var(--sw-muted)] mt-1">
                          {rev.source_branch} → {rev.target_branch} · SHA={(rev.commit_sha || '').slice(0, 10)} · {rev.model_used} · {(rev.duration_ms / 1000).toFixed(1)}s · {fmtTime(rev.created_at, lang)}
                        </div>
                      </div>
                      {rev.web_url && (
                        <a href={rev.web_url} target="_blank" rel="noreferrer" className="sw-btn-ghost px-2.5 py-1 text-[10px] shrink-0">
                          {rev.gitlab_project_id>=4e15?'GitHub':'GitLab'} <ExternalLink className="h-3 w-3" />
                        </a>
                      )}
                    </div>

                    {/* Generalized Merge Conflict Diagnostic Panel */}
                    {mrOpen && (glMr?.has_conflicts || conflictDiag[rev.id]) && (
                      <div className="px-4 py-3 border-b border-[#ff4d00]/40 bg-[#ff4d00]/10 space-y-2.5 font-mono text-xs">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <span className="font-semibold text-[#ff4d00]">
                            MERGE BLOCKED // {conflictDiag[rev.id]?.reason_code?.toUpperCase() || (glMr?.has_conflicts ? 'GIT CONFLICT' : glMr?.detailed_merge_status?.toUpperCase())}
                          </span>
                          <div className="flex flex-wrap items-center gap-2">
                            <button
                              disabled={!!busy}
                              onClick={() =>
                                run(`diag-${rev.id}`, async () => {
                                  const d = await api.mergeCheckReview(rev.id);
                                  setConflictDiag((prev) => ({ ...prev, [rev.id]: d.mergeable ? undefined : d }));
                                  refetchMrs();
                                  return d.reason_summary || t('已完成合并冲突诊断', 'Conflict diagnosis completed');
                                })
                              }
                              className="sw-btn-ghost px-2.5 py-1 text-[10px]"
                            >
                              {busy === `diag-${rev.id}` ? t('诊断中...', 'DIAGNOSING...') : t('查看冲突文件与原因', 'INSPECT CONFLICTS')}
                            </button>
                            {(glMr?.has_conflicts || conflictDiag[rev.id]?.can_ai_resolve) && (
                              <button
                                disabled={!!busy || fixPending || outdated || !latest || rev.status !== 'completed'}
                                onClick={() =>
                                  run(`res-${rev.id}`, async () => {
                                    track(await api.resolveReviewConflicts(rev.id), `fix-${rev.id}`);
                                    setConflictDiag(prev => ({ ...prev, [rev.id]: undefined }));
                                    refetchReviews();
                                    return t(
                                      `正在解决 MR !${rev.mr_iid} 的冲突，测试通过后将自动推送。`,
                                      `Resolving conflicts on MR !${rev.mr_iid}. Changes will be pushed after tests pass.`
                                    );
                                  })
                                }
                                className="sw-btn-signal px-3 py-1 text-[10px]"
                              >
                                <Terminal className="h-3 w-3" /> {t('AI AGENT 解决冲突', 'AI RESOLVE CONFLICTS')}
                              </button>
                            )}
                          </div>
                        </div>
                        <p className="text-[11px] text-[var(--sw-ink)] font-sans">
                          {conflictDiag[rev.id]?.reason_summary ||
                            t(
                              `源分支 ${rev.source_branch} 与目标分支 ${rev.target_branch} 存在重叠修改冲突，无法自动合并。点击「查看冲突文件与原因」定位具体冲突代码段，或直接派发「AI AGENT 解决冲突」。`,
                              `Diverging edits between ${rev.source_branch} and ${rev.target_branch} prevent auto-merge. Inspect exact conflict markers or dispatch AI conflict resolution.`
                            )}
                        </p>
                        {conflictDiag[rev.id]?.conflict_excerpts?.length > 0 && (
                          <div className="space-y-2">
                            {conflictDiag[rev.id].conflict_excerpts.map((ex: any, i: number) => (
                              <div key={i} className="border border-[var(--sw-line)] bg-[#050507] p-2.5">
                                <div className="text-[10px] text-[#ff4d00] mb-1">CONFLICT FILE: {ex.file}</div>
                                <pre className="text-[10px] text-zinc-300 overflow-x-auto whitespace-pre-wrap">{ex.hunks}</pre>
                              </div>
                            ))}
                          </div>
                        )}
                        {conflictDiag[rev.id]?.manual_commands && (
                          <div className="border border-[var(--sw-line)] bg-[#050507] p-2.5">
                            <div className="text-[10px] text-zinc-400 mb-1">MANUAL RESOLUTION COMMANDS:</div>
                            <pre className="text-[10px] text-emerald-400 overflow-x-auto whitespace-pre-wrap">{conflictDiag[rev.id].manual_commands}</pre>
                          </div>
                        )}
                      </div>
                    )}

                    {mrOpen && outdated && <p className="px-4 py-2 text-sm text-amber-600 dark:text-amber-400">{t('MR 已更新，请重新审查后再修复或合并。', 'New commits require another review before fixing or merging.')}</p>}
                    {coverage?.complete===false && <div className="p-4 text-sm bg-amber-500/10 break-words">
                      {t('差异未完整覆盖，需人工核对','Incomplete diff. Manual review required')} · {coverage.included}/{coverage.total}
                      {coverage.omitted?.length>0 && <details><summary className="cursor-pointer">{t('未完整审查的文件','Files not fully reviewed')}</summary>
                        {coverage.omitted.map((f:any,i:number)=><p key={i} className="font-mono text-xs break-all">{f.path} · {f.reason}</p>)}</details>}
                    </div>}
                    {failures.length>0 && <div className="p-4 flex flex-wrap gap-3 items-center text-sm bg-amber-500/10">
                      <span>{t('未成功回写','Not delivered')} · {failures.map(k=>k==='comment'?t('评论','Comment'):k==='review'?t('审查状态','Review status'):t('门禁状态','Gate status')).join(' / ')}</span>
                      {mrOpen&&latest&&!outdated&&<button className="sw-btn-ghost px-2 py-1" disabled={!!busy} onClick={()=>run('publish-'+row.id,async()=>{
                        try{await api.republishReview(row.id);return t('回写完成，未重新调用审查模型。','Published without rerunning the review.');}
                        finally{refetchReviews();qc.invalidateQueries({queryKey:['delivery-detail']});}
                      })}>{t('仅补发失败项','Retry undelivered updates')}</button>}
                    </div>}
                    {rev.status==='interrupted'&&<p className="p-4 text-sm">{t('任务已中断，请核对最新提交并重新审查。','Task interrupted. Check the latest commit and review again.')}</p>}
                    {rev.verdict==='blocked' && mrOpen && <p className="px-4 py-2 text-sm text-amber-700 dark:text-amber-400">{t('门禁已阻断，请处理失败检查并重新审查。','Merge blocked. Resolve failed checks and review again.')}</p>}
                    {/* Action Bar */}
                    {mrOpen && rev.status === 'completed' && (
                      <div className="px-4 py-2.5 border-b border-[var(--sw-line)] flex flex-wrap items-center gap-2">
                        {(rev.finding_count ?? findings.length) > 0 && (
                          <button
                            disabled={!!busy || fixPending || outdated || !latest}
                            onClick={() =>
                              run(`fix-${rev.id}`, async () => {
                                track(await api.aiFixReview(rev.id), `fix-${rev.id}`);
                                refetchReviews();
                                return t(
                                  `已提交 MR !${rev.mr_iid} 的修复任务。`,
                                  `Fix queued for MR !${rev.mr_iid}.`
                                );
                              })
                            }
                            className="sw-btn-signal px-3.5 py-1.5"
                          >
                            {busy === `fix-${rev.id}` ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Terminal className="h-3.5 w-3.5" />}
                            {t('按审查建议修复', 'Apply fixes')}
                          </button>
                        )}
                        <button
                          disabled={!!busy || fixPending || outdated || !!glMr?.has_conflicts || rev.verdict==='blocked' || !latest}
                          onClick={() =>
                            window.confirm(t(`确认合并 MR !${rev.mr_iid}？`, `Merge MR !${rev.mr_iid}?`)) && run(`merge-${rev.id}`, async () => {
                              let mergeResult;
                              try {
                                mergeResult=await api.mergeReviewMr(rev.id, t(`通过 Shipwright 审查后合并（${rev.id}）`, `Merged via Shipwright after review ${rev.id}`));
                              } catch (err: any) {
                                if (glMr?.has_conflicts) refetchMrs();
                                throw err;
                              }
                              refetchReviews();
                              refetchMrs();
                              qc.invalidateQueries({ queryKey: ['overview'] });
                              qc.invalidateQueries({ queryKey: ['releases'] });
                              if(mergeResult.followup==='pending') return t('已合并，预览清理和索引等待调度。','Merged. Cleanup and indexing are pending.');
                              if(mergeResult.followup==='needs_reconciliation') return t('代码平台已确认合并，本地记录待核对。请勿再次合并。','Merge confirmed. Verify the local record before proceeding.');
                              return t(`MR !${rev.mr_iid} 已合并，预览清理已排队。`, `Merged MR !${rev.mr_iid}. Preview cleanup queued.`);
                            })
                          }
                          className="sw-btn-ink px-3.5 py-1.5"
                        >
                          {busy === `merge-${rev.id}` ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <GitMerge className="h-3.5 w-3.5" />}
                          {glMr?.has_conflicts ? t('存在冲突 (需先解决)', 'CONFLICTED (RESOLVE FIRST)') : t('批准并合并 MR', 'APPROVE & MERGE')}
                        </button>
                        <button
                          disabled={!!busy || fixPending || outdated || !latest}
                          onClick={() =>
                            window.confirm(t(`确认关闭 MR !${rev.mr_iid}？`, `Close MR !${rev.mr_iid}?`)) && run(`close-${rev.id}`, async () => {
                              await api.closeReviewMr(rev.id, t('通过 Shipwright 关闭', 'Closed from Shipwright'));
                              refetchReviews();
                              refetchMrs();
                              qc.invalidateQueries({ queryKey: ['overview'] });
                              qc.invalidateQueries({ queryKey: ['releases'] });
                              return t(`MR !${rev.mr_iid} 已关闭，预览清理已排队。`, `Closed MR !${rev.mr_iid}. Preview cleanup queued.`);
                            })
                          }
                          className="sw-btn-ghost px-3 py-1.5 hover:!border-rose-500 hover:!text-rose-400"
                        >
                          {busy === `close-${rev.id}` ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <XCircle className="h-3.5 w-3.5" />}
                          {t('打回关闭 MR', 'CLOSE MR')}
                        </button>
                      </div>
                    )}

                    <div className="p-4 space-y-4">
                      <p className="text-xs text-[var(--sw-ink)] leading-relaxed">{rev.summary}</p>

                      <div className="flex gap-3 items-center text-xs text-[var(--sw-muted)]">
                        {detailButton(rev.id)}
                        {rev.status === 'completed' && <span>{t('发现项', 'Findings')} {rev.finding_count ?? findings.length}</span>}
                      </div>
                      {details?.id === rev.id && <>
                      {dec.last_ai_fix && <AgentFlightRecorder fix={dec.last_ai_fix} />}
                      <div className="grid grid-cols-2 sm:grid-cols-4 gap-px bg-[var(--sw-line)] border border-[var(--sw-line)]">
                        <div className="bg-[var(--sw-recess)] p-3">
                          <div className="sw-kicker">{t('自动部署安全概率', 'Safe to deploy')}</div>
                          <div className="font-mono text-sm font-semibold tabular-nums text-[var(--sw-ink)] mt-1">
                            {Math.round((dec.auto_deploy_safe_probability || 0) * 100)}% <span className="text-[10px] text-[var(--sw-muted)]">({dec.gpu_ms ?? '?'}ms)</span>
                          </div>
                        </div>
                        <div className="bg-[var(--sw-recess)] p-3">
                          <div className="sw-kicker">{t('下游调用', 'Downstream callers')}</div>
                          <div className="font-mono text-xs text-[var(--sw-ink)] mt-1 truncate">
                            {(graph.affected_files || []).map((x: any) => x.path).join(', ') || '0'}
                          </div>
                        </div>
                        <div className="bg-[var(--sw-recess)] p-3">
                          <div className="sw-kicker">{t('相关测试', 'Related tests')}</div>
                          <div className="font-mono text-sm font-semibold tabular-nums text-[var(--sw-ink)] mt-1">
                            {(graph.related_tests || []).length}
                          </div>
                        </div>
                        <div className="bg-[var(--sw-recess)] p-3">
                          <div className="sw-kicker">{t('相关故障', 'Related incidents')}</div>
                          <div className="font-mono text-sm font-semibold tabular-nums text-[#ff4d00] mt-1">
                            {(rev.impact?.similar_incidents || []).length + (graph.related_incidents || []).length}
                          </div>
                        </div>
                      </div>

                      {findings.length > 0 && (
                        <div className="border border-[var(--sw-line)] divide-y divide-[var(--sw-line)]">
                          {findings.map((f: any, i: number) => (
                            <div key={i} className="p-3 bg-[var(--sw-recess)]/50 space-y-1">
                              <div className="flex items-center gap-2">
                                <span className={`px-1.5 py-0.5 text-xs uppercase font-semibold shrink-0 ${statusPill(f.severity)}`}>
                                  {f.severity}
                                </span>
                                <span className="text-xs font-semibold text-[var(--sw-ink)]">{f.title}</span>
                                {f.file && (
                                  <span className="text-xs text-[var(--sw-muted)] ml-auto break-all">
                                    {f.file}:{f.line}
                                  </span>
                                )}
                              </div>
                              {f.evidence && <pre className="font-mono text-xs whitespace-pre-wrap break-all bg-[var(--sw-surface)] border border-[var(--sw-line)] px-2.5 py-2">{f.evidence}</pre>}
                              <p className="text-xs text-[var(--sw-muted)] leading-relaxed">{f.detail}</p>
                                  {f.suggestion && <p className="text-[13px] text-emerald-700 dark:text-emerald-400">{t('建议', 'Suggestion')} · {f.suggestion}</p>}
                            </div>
                          ))}
                        </div>
                      )}
                      </>}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        )}

        {/* TAB 2: CI HEALER */}
        {tab === 'healer' && (
          <div className="grid grid-cols-1 xl:grid-cols-12 gap-5">
            <div className="xl:col-span-4 sw-panel self-start">
              <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center justify-between">
                <span className="sw-kicker">{t('CI 流水线', 'Pipelines')}</span>
                <button onClick={() => { refetchPipes(); refetchHeals(); qc.invalidateQueries({queryKey:['pipeline-jobs']}); }} className="text-xs text-[var(--sw-muted)] hover:text-[#ff4d00]">
                  {t('刷新', 'REFRESH')}
                </button>
              </div>
              <div className="divide-y divide-[var(--sw-line)]">
                {(pipesData?.items || []).map((p: any) => {
                  const existingHeal = (healsData?.items || []).find((h: any) => h.pipeline_id === p.id && h.fix_mr_iid);
                  return (
                    <div key={p.id} className="p-3.5 flex items-center justify-between gap-2">
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <a href={p.web_url} target="_blank" rel="noreferrer" className="font-mono text-xs font-semibold text-[var(--sw-ink)] hover:text-[#ff4d00]">
                            #{p.id}
                          </a>
                          <span className={`px-1.5 py-0.5 text-xs ${statusPill(p.status)}`}>
                            {statusLabel(p.status, lang)}
                          </span>
                        </div>
                        <div className="text-xs text-[var(--sw-muted)] truncate mt-0.5">
                          {p.ref} · {(p.sha || '').slice(0, 8)}
                        </div>
                      </div>
                      {['failed','running'].includes(p.status) && selectedPid && <PipelineChecks key={selectedPid+'-'+p.id}
                       pid={selectedPid} runId={p.id} existing={existingHeal}
                       disabled={!!busy||pending(`pipe-${selectedPid}-${p.id}`)}
                       onHeal={id=>run(`pipe-${p.id}`,async()=>{
                         track(await api.triggerHeal(selectedPid,p.id,id,undefined,true),`pipe-${selectedPid}-${p.id}`);
                         return t(`流水线 #${p.id} 的修复已排队`,`Repair queued for pipeline #${p.id}.`);
                       })} />}
                    </div>
                  );
                })}
              </div>
            </div>

            <div className="xl:col-span-8 space-y-4">
              {(healsData?.items || []).map((row: any) => {
                const h = details?.id === row.id ? details : row;
                return (
                <div key={h.id} className="sw-panel">
                  <div className="px-4 py-3 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex flex-wrap items-start justify-between gap-2">
                    <div>
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-mono text-sm font-semibold text-[var(--sw-ink)]">
                          PIPE #{h.pipeline_id} · {h.job_name}
                        </span>
                        {h.status === 'running' ? (
                          <span className="inline-flex items-center gap-1.5 border border-[#ff4d00]/50 bg-[#ff4d00]/15 text-[#ff4d00] px-2 py-0.5 text-xs">
                            <Loader2 className="h-3 w-3 animate-spin" /> {t('修复中…', 'Repairing…')}
                          </span>
                        ) : (
                          <span className={`px-2 py-0.5 text-xs ${statusPill(h.status)}`}>
                            {statusLabel(h.status, lang)}
                          </span>
                        )}
                        {h.verified && (
                          <span className="border border-emerald-500/40 text-emerald-700 dark:text-emerald-400 px-1.5 py-0.5 text-xs">
                            SANDBOX PASS
                          </span>
                        )}
                      </div>
                      <div className="text-xs break-words text-[var(--sw-muted)] mt-1">
                        DECISION_8B={h.triage?.category || 'n/a'} ({h.triage?.gpu_ms ?? '?'}ms) · {(h.duration_ms / 1000).toFixed(1)}s · {fmtTime(h.created_at, lang)}
                      </div>
                    </div>
                    {h.fix_mr_url && (
                      <a href={h.fix_mr_url} target="_blank" rel="noreferrer" className="sw-btn-signal px-3 py-1.5">
                        FIX MR !{h.fix_mr_iid} <ExternalLink className="h-3 w-3" />
                      </a>
                    )}
                  </div>

                  <div className="p-4 space-y-3">
                    <p className="text-xs text-[var(--sw-ink)] sw-recess p-3">{h.root_cause}</p>
                    {detailButton(h.id)}
                    {h.test_output && <pre className="overflow-x-auto p-3 sw-recess text-xs">{h.test_output}</pre>}
                    {h.triage?.agent && <AgentFlightRecorder fix={{ status: 'fixed', ...h.triage.agent }} />}
                    {h.patch_diff && (
                      <pre className="border border-[var(--sw-line)] bg-[#050507] p-3.5 text-[11px] font-mono overflow-x-auto leading-relaxed">
                        {h.patch_diff.split('\n').map((l: string, idx: number) => (
                          <span
                            key={idx}
                            className={
                              l.startsWith('+') && !l.startsWith('+++')
                                ? 'text-emerald-400 block'
                                : l.startsWith('-') && !l.startsWith('---')
                                ? 'text-rose-400 block'
                                : 'text-zinc-500 block'
                            }
                          >
                            {l || ' '}
                          </span>
                        ))}
                      </pre>
                    )}
                  </div>
                </div>
              ); })}
            </div>
          </div>
        )}

        {/* TAB 3: ISSUE TO PR */}
        {tab === 'issue' && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              if (!selectedPid || !issueRepo || !issueTitle.trim()) return;
              run('issue', async () => {
                const res = await api.issueToMr({
                  gitlab_project_id: selectedPid,
                  title: issueTitle.trim(),
                  description: issueDesc.trim() || issueTitle.trim(),
                });
                setDrafts(prev=>prev[selectedPid]===draft?{...prev,[selectedPid]:{title:'',description:''}}:prev);
                refetchMrs();
                return t(`已从 ${res.branch} 创建 MR !${res.mr_iid}。`, `Created MR !${res.mr_iid} on ${res.branch}.`);
              });
            }}
            className="sw-panel max-w-2xl"
          >
            <div className="px-5 py-3 border-b border-[var(--sw-line)] bg-[var(--sw-recess)]">
              <div className="sw-kicker">AUTONOMOUS FEATURE AGENT // ISSUE → BRANCH → TESTS → MR</div>
              <h2 className="text-sm font-semibold text-[var(--sw-ink)] mt-0.5">
                {t('真实仓库需求自动编码并提 MR', 'Autonomous Issue-to-MR Coding Agent')}
              </h2>
            </div>
            <div className="p-5 space-y-4">
              <div>
                <label className="block sw-kicker mb-1.5">{t('需求标题 // ISSUE TITLE', 'ISSUE TITLE')}</label>
                <input
                  required
                  value={issueTitle}
                  disabled={!issueRepo||!!busy} onChange={(e) => updateDraft({title:e.target.value})}
                  className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)] focus:outline-none focus:border-[#ff4d00]"
                  placeholder={t('例如：为 API 增加新字段并补充单元测试', 'e.g. Add currency field to quote endpoint with unit tests')}
                />
              </div>
              <div>
                <label className="block sw-kicker mb-1.5">{t('详细描述与验收条件 // SPECIFICATION', 'SPECIFICATION & ACCEPTANCE CRITERIA')}</label>
                <textarea
                  rows={4}
                  value={issueDesc}
                  disabled={!issueRepo||!!busy} onChange={(e) => updateDraft({description:e.target.value})}
                  className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)] focus:outline-none focus:border-[#ff4d00]"
                  placeholder={t('描述接口行为、边界校验、测试要求...', 'Describe expected behavior, edge cases, and verification criteria...')}
                />
              </div>
              <div className="flex items-center gap-2 flex-wrap text-sm">
                <GitBranch size={14}/>{t('目标仓库','Target repository')}
                <strong className="break-all">{issueRepo?.path_with_namespace||'—'}</strong>
                <code>{issueRepo?.default_branch || '—'}</code>
              </div>
              <button type="submit" disabled={!!busy || !issueRepo || !issueTitle.trim()} className="sw-btn-signal px-4 py-2.5">
                {busy === 'issue' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
                {t('实现需求并创建 MR', 'Implement and open MR')}
              </button>
            </div>
          </form>
        )}
      </div>
    </AppShell>
  );
}
