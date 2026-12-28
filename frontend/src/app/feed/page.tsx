'use client';

import React, { useEffect, useRef, useState } from 'react';
import Link from 'next/link';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  ArrowUpRight,
  Activity,
  ChevronDown,
  CheckCircle2,
  Boxes,
  ExternalLink,
  GitBranch,
  GitMerge,
  GitPullRequest,
  Loader2,
  BookOpen,
  Plus,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  Wrench,
  X,
  XCircle,
} from 'lucide-react';
import { AppShell } from '@/components/shell';
import { ReleasePlan,confirmApproval } from '@/components/release-plan';
import { api, fmtTime, statusLabel, statusPill } from '@/lib/api';
import { useI18n } from '@/lib/i18n';
import { useJobTracker } from '@/lib/use-job-tracker';

function DiffViewer({ diff }: { diff: string }) {
  return (
    <pre className="border border-[var(--sw-line)] bg-[#050507] p-3.5 text-xs font-mono leading-relaxed overflow-x-auto">
      {diff.split('\n').map((line, i) => {
        const cls =
          line.startsWith('+') && !line.startsWith('+++')
            ? 'text-emerald-400 bg-emerald-500/10 block -mx-3.5 px-3.5'
            : line.startsWith('-') && !line.startsWith('---')
            ? 'text-rose-400 bg-rose-500/10 block -mx-3.5 px-3.5'
            : line.startsWith('@@')
            ? 'text-[#ff4d00] block'
            : 'text-zinc-400 block';
        return (
          <span key={i} className={cls}>
            {line || ' '}
          </span>
        );
      })}
    </pre>
  );
}

export default function FeedPage() {
  const qc = useQueryClient();
  const { lang, t } = useI18n();
  const [connectOpen, setConnectOpen] = useState(false);
  const [hookWarnings, setHookWarnings] = useState<Record<number, boolean>>({});
  const [selectedPid, setSelectedPid] = useState<number | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [toast, setToast] = useState<{ type: 'ok' | 'err'; text: string } | null>(null);
  const [drawer, setDrawer] = useState<{ kind: 'review' | 'heal'; data: any } | null>(null);

  const { track, pending: tracking } = useJobTracker(setToast);
  const detailDialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = detailDialog.current;
    if (!dialog || !drawer) return;
    dialog.showModal();
    return () => dialog.close();
  }, [drawer]);

  const { data: ov, isLoading, isError, refetch, dataUpdatedAt } = useQuery({
    queryKey: ['overview'],
    queryFn: () => api.overview(),
    refetchInterval: 15_000,
  });

  const { data: glProjects, isLoading: projectsLoading, isError: projectsError } = useQuery({
    queryKey: ['gitlab-projects'],
    queryFn: () => api.gitlabProjects(),
    enabled: connectOpen,
  });

  const repos = ov?.repos || [];
  useEffect(() => {
    if (!selectedPid && repos.length > 0) setSelectedPid(repos[0].gitlab_project_id);
  }, [repos, selectedPid]);

  const primaryRepo = repos.find((r: any) => r.gitlab_project_id === selectedPid) || repos[0];
  const projectName = (id: number) => repos.find((r: any) => r.gitlab_project_id === id)?.path_with_namespace || '#' + id;
  const kpi = ov?.kpi || {};
  const pending = ov?.pending_approvals || [];
  const reviews = ov?.recent_reviews || [];
  const heals = ov?.recent_heals || [];
  const liveReleases = ov?.live_releases || [];

  async function inspect(kind: 'review' | 'heal', id: string) {
    setToast(null);
    try {
      const data = kind === 'review' ? await api.review(id) : await api.heal(id);
      setDrawer({ kind, data });
    } catch (e) {
      setToast({ type: 'err', text: e instanceof Error ? e.message : t('读取详情失败', 'Unable to load details') });
    }
  }

  async function runAction(key: string, fn: () => Promise<string>) {
    if (busy) return;
    setBusy(key);
    setToast(null);
    try {
      const msg = await fn();
      setToast({ type: 'ok', text: msg });
      qc.invalidateQueries({ queryKey: ['overview'] });
      qc.invalidateQueries({ queryKey: ['repos'] });
      qc.invalidateQueries({ queryKey: ['releases'] });
      qc.invalidateQueries({ queryKey: ['reviews'] });
      qc.invalidateQueries({ queryKey: ['heals'] });
    } catch (e: any) {
      setToast({ type: 'err', text: e.message || t('执行失败', 'Execution failed') });
    } finally {
      setBusy(null);
    }
  }

  return (
    <AppShell>
      <div className="space-y-6">
        {toast && (
          <div
            className={`sticky top-16 z-20 rounded-lg shadow-md bg-[var(--sw-surface)] border px-4 py-2.5 text-sm flex items-center justify-between ${
              toast.type === 'ok'
                ? 'border-emerald-500/40 text-emerald-700 dark:text-emerald-400'
                : 'border-rose-500/40 text-rose-700 dark:text-rose-400'
            }`}
          >
            <span role={toast.type === 'err' ? 'alert' : 'status'} className="break-words min-w-0">{toast.text}</span>
            <button aria-label={t('关闭提示', 'Dismiss')} onClick={() => setToast(null)} className="ml-4 opacity-70 hover:opacity-100">
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h1 className="text-2xl font-semibold tracking-tight">{t('交付总览', 'Delivery overview')}</h1>
            <p className="sw-hint mt-1">{t('全部仓库', 'All repositories')} · {isLoading ? '—' : repos.length} {t('个已接入', 'connected')}</p>
          </div>
          <div className="flex gap-3 sm:gap-5 items-center">
            {!!dataUpdatedAt && <span className="sw-hint sw-tabular hidden sm:inline">
              {t('更新于 ', 'Updated ')}{new Date(dataUpdatedAt).toLocaleTimeString(lang === 'zh' ? 'zh-CN' : 'en-US')}
            </span>}
            <button disabled={!ov} onClick={() => setConnectOpen(!connectOpen)} aria-expanded={connectOpen} className="sw-btn-signal h-10 px-4">
              <Plus size={16} />{t('接入仓库', 'Connect repository')}
            </button>
          </div>
        </div>
        {isError && <div role="alert" className="sw-panel p-4 flex gap-4 flex-wrap items-center text-sm">
          {t('无法刷新总览数据。请检查连接后重试。', 'Could not refresh the overview. Check your connection and retry.')}
          <button className="sw-btn-ghost px-3 py-1.5" onClick={() => refetch()}>{t('重试', 'Retry')}</button>
        </div>}
        {isLoading && <div className="sw-panel p-8 flex items-center justify-center gap-2 text-sm" role="status">
          <Loader2 className="w-4 h-4 animate-spin" />{t('正在加载总览…', 'Loading overview…')}
        </div>}
        {ov && <>
        <section className="sw-panel overflow-hidden">
          {ov && (
            <div className="grid grid-cols-2 lg:grid-cols-4 gap-px bg-[var(--sw-line)]">
              {[
                { icon: GitPullRequest, label: t('已审查 MR', 'Reviewed MRs'), value: kpi.mr_reviews ?? 0, href: '/reviews' },
                { icon: Wrench, label: t('CI 修复通过 / 已分诊', 'CI fixes / triaged'), value: `${kpi.verified_heals ?? 0} / ${kpi.ci_heals ?? 0}`, href: '/reviews' },
                { icon: Boxes, label: t('运行中环境', 'Live environments'), value: kpi.live_environments ?? 0, href: '/releases' },
                { icon: BookOpen, label: t('历史经验', 'Lessons recorded'), value: kpi.memory_lessons ?? 0, href: '/memory' },
              ].map(({ icon: Icon, value, label, href }) => (
                <Link key={label} href={href} className="min-w-0 p-4 sm:px-6 sm:py-5 bg-[var(--sw-surface)] hover:bg-[var(--sw-active)] transition-colors group">
                  <span className="flex gap-2 items-center text-xs sm:text-sm text-[var(--sw-muted)]">
                    <Icon className="w-4 h-4 shrink-0 hidden sm:inline" />{label}
                    <ArrowUpRight className="w-4 h-4 ml-auto opacity-0 group-hover:opacity-100 hidden sm:inline" />
                  </span>
                  <span className="block mt-2 tabular-nums text-2xl sm:text-3xl font-medium tracking-tight">{value}</span>
                </Link>
              ))}
            </div>
          )}
          {ov?.queue && (
            <div className="flex flex-wrap items-center gap-x-6 gap-y-2 border-t border-[var(--sw-line)] px-4 sm:px-6 py-3 text-[13px] text-[var(--sw-muted)] tabular-nums">
              <span className="inline-flex items-center gap-2 text-[var(--sw-ink)]"><Activity size={16} className={ov.queue.workers && ov.queue.schedulers ? 'text-emerald-500' : 'text-amber-500'} />{t('任务队列', 'Task queue')}</span>
              <span className="font-medium text-[var(--sw-ink)]">{ov.queue.scope==='mine'?t('我的任务','My jobs'):t('全部任务','All jobs')}</span>
              <Link href="/jobs?state=queued">{t('等待', 'Queued')} {ov.queue.queued}</Link>
              <Link href="/jobs?state=running">{t('执行中', 'Running')} {ov.queue.running}</Link>
              <Link href="/jobs?state=uncertain" className={ov.queue.uncertain ? 'text-amber-600 dark:text-amber-400' : ''}>{t('待核对', 'To check')} {ov.queue.uncertain}</Link>
              <Link href="/jobs?state=recent_failed" className={ov.queue.failed_24h ? 'text-rose-600 dark:text-rose-400' : ''}>{t('近 24 小时失败', 'Failed in 24h')} {ov.queue.failed_24h}</Link>
              <span className={`sm:ml-auto ${!ov.queue.workers || !ov.queue.schedulers ? 'text-rose-600 dark:text-rose-400' : ''}`}>
                Worker × {ov.queue.workers} · {t('调度器', 'Scheduler')} × {ov.queue.schedulers}
              </span>
            </div>
          )}
          {liveReleases.length > 0 && (
            <div className="px-5 py-3 border-t border-[var(--sw-line)] bg-[var(--sw-recess)] flex flex-wrap items-center gap-2">
              <span className="sw-kicker mr-2">{t('运行中', 'Live environments')}</span>
              {liveReleases.map((rel: any) => (
                <a
                  key={rel.id}
                  href={rel.preview_url || '/releases'}
                  target={rel.preview_url ? '_blank' : undefined}
                  rel="noreferrer"
                  className="inline-flex items-center gap-2 border border-[var(--sw-line)] bg-[var(--sw-surface)] hover:border-[#ff4d00] px-2.5 py-1 font-mono text-xs text-[var(--sw-ink)] transition-colors"
                >
                  <span className={`h-1.5 w-1.5 rounded-full ${rel.status === 'healthy' ? 'bg-emerald-500' : 'bg-amber-500'}`} />
                  <span className="font-semibold uppercase">{rel.environment}{rel.mr_iid ? ` !${rel.mr_iid}` : ''}</span>
                  <span className="text-[var(--sw-muted)]">{(rel.commit_sha || '').slice(0, 7)}</span>
                  <ArrowUpRight className="h-3 w-3 text-[var(--sw-muted)]" />
                </a>
              ))}
            </div>
          )}

        </section>

        <section className="sw-panel overflow-hidden">
          <div className="px-4 sm:px-6 py-4 sm:py-5 flex items-center justify-between flex-wrap gap-4">
            {primaryRepo ? (
              <>
                <div className="flex flex-wrap gap-x-6 items-center gap-y-3 min-w-0">
                  <div className="flex gap-3 items-center min-w-0">
                    <GitBranch className="w-5 h-5 shrink-0 text-[var(--sw-accent)]" />
                    <div className="min-w-0">
                      <label htmlFor="current-repo" className="sw-hint">{t('当前仓库', 'Current repository')}</label>
                      <div className="relative flex items-center gap-2 py-1 text-base font-semibold rounded-md focus-within:ring-2 focus-within:ring-[var(--sw-accent)]">
                        <span className="break-all">{primaryRepo.path_with_namespace}</span><ChevronDown size={16} className="shrink-0" />
                        <select id="current-repo" value={primaryRepo.gitlab_project_id} onChange={e => setSelectedPid(Number(e.target.value))}
                          className="absolute inset-0 w-full h-full opacity-0 cursor-pointer">
                          {repos.map((r: any) => <option key={r.gitlab_project_id} value={r.gitlab_project_id}>{r.path_with_namespace}</option>)}
                        </select>
                      </div>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-2 text-[13px] text-[var(--sw-muted)] break-all">
                    <span className="font-mono">{primaryRepo.default_branch}</span><span>·</span>
                    {primaryRepo.indexed_commit_sha ? <span>{t('已索引', 'Indexed')} <code>{primaryRepo.indexed_commit_sha.slice(0, 8)}</code></span>
                      : <span>{t('尚未建立索引', 'Not indexed')}</span>}
                    {hookWarnings[primaryRepo.gitlab_project_id] ?
                      <span role="alert" className="text-amber-700 dark:text-amber-400">
                        {t('仓库已连接，未能确认自动触发。请检查 Webhook 后重新同步。', 'Repository connected. Could not verify the webhook. Check it and resync.')}
                      </span> :
                      primaryRepo.webhook_id && <span className="inline-flex items-center gap-1 ml-2"><CheckCircle2 className="w-4 h-4 text-emerald-500" />{t('已关联 Webhook', 'Webhook linked')}</span>}
                  </div>
                </div>
                <div className="flex items-center gap-3">
                  {primaryRepo.web_url && <a href={primaryRepo.web_url} target="_blank" rel="noreferrer" className="sw-btn-ghost h-10 px-3">
                    {primaryRepo.gitlab_project_id>=4e15?"GitHub":"GitLab"} <ExternalLink size={14} />
                  </a>}
                  <button disabled={!!busy || tracking(`index-${primaryRepo.gitlab_project_id}`)} onClick={() => runAction('reindex', async () => {
                    const res = await api.indexRepo(primaryRepo.gitlab_project_id);
                    if (res.status === 'unchanged') {
                      return t('索引已是最新，未重复调用向量服务。', 'The index is current. No embeddings were requested.');
                    }
                    return t(`索引已同步，共 ${res.chunks_indexed} 个代码片段。`, `Indexed ${res.chunks_indexed} code fragments.`);
                  })} className="sw-btn-ghost h-10 px-3">
                    <RefreshCw className={`w-3.5 h-3.5 ${busy === 'reindex' ? 'animate-spin' : ''}`} />
                    {tracking(`index-${primaryRepo.gitlab_project_id}`) ? t('索引中…', 'Indexing…') : t('同步索引', 'Sync index')}
                  </button>
                </div>
              </>
            ) : <p className="sw-hint">{t('接入第一个仓库后，即可开始审查 MR。', 'Connect a repository to start reviewing changes.')}</p>}
          </div>
          {connectOpen && (
            <div className="p-5 border-t border-[var(--sw-line)] bg-[var(--sw-bg)] space-y-3">
              <div className="flex items-center justify-between">
                <a className="sw-btn-ghost px-2 py-1 text-xs" href="/settings#git">{t('接入 GitHub','Connect GitHub')}</a>
                <span className="sw-kicker">{t('选择 GitLab 仓库' , 'Select a GitLab repository')}</span>
                <button onClick={() => setConnectOpen(false)} className="font-mono text-xs text-[var(--sw-muted)] hover:text-[var(--sw-ink)]">
                  [{t('收起', 'CLOSE')}]
                </button>
              </div>
              {projectsLoading && <div className="sw-hint" role="status">{t('正在加载项目…', 'Loading projects…')}</div>}
              {projectsError && <div className="sw-hint" role="alert">{t('无法从 GitLab 加载仓库。', 'Could not load repositories from GitLab.')}</div>}
              {glProjects?.items?.length === 0 && <div className="sw-hint">{t('没有可用仓库。', 'No repositories available.')}</div>}
              <div className="grid grid-cols-1 md:grid-cols-2 gap-px bg-[var(--sw-line)] border border-[var(--sw-line)]">
                {(glProjects?.items || []).map((p: any) => {
                  const connected = repos.some((r: any) => r.gitlab_project_id === p.id);
                  return (
                    <div key={p.id} className="bg-[var(--sw-surface)] px-4 py-3 flex items-center justify-between gap-3">
                      <div className="min-w-0">
                        <div className="font-mono text-xs font-semibold text-[var(--sw-ink)] truncate">{p.path_with_namespace}</div>
                        <div className="font-mono text-xs text-[var(--sw-muted)]">ID #{p.id} · {p.default_branch || 'main'}</div>
                      </div>
                      <button
                        disabled={!!busy || tracking(`index-${p.id}`)}
                        onClick={() =>
                          runAction(`connect-${p.id}`, async () => {
                            const res = await api.connectRepo({ gitlab_project_id: p.id, register_webhook: true, index_now: true });
                            setHookWarnings(previous => ({ ...previous, [p.id]: res.webhook_registered === false }));
                            track(res.index, `index-${p.id}`);
                            setSelectedPid(p.id);
                            setConnectOpen(false);
                            return t(`已接入 ${res.repository.path_with_namespace}`, `CONNECTED: ${res.repository.path_with_namespace}`);
                          })
                        }
                        className="sw-btn-ghost px-3 py-1.5 shrink-0"
                      >
                        {busy === `connect-${p.id}` ? t('接入中', 'SYNCING') : connected ? t('重新同步', 'RESYNC') : t('一键接入', 'CONNECT')}
                      </button>
                    </div>
                  );
                })}
              </div>
            </div>
          )}
        </section>

        {pending.length === 0 ? (
          <div className="sw-panel px-4 py-3 flex flex-wrap items-center justify-between gap-2 text-sm">
            <div className="flex items-center gap-2.5 text-[var(--sw-muted)]">
              <span className="h-2 w-2 rounded-full bg-emerald-500" />
              <span>
                {t(
                  '当前没有待审批的发布',
                  'No releases awaiting approval'
                )}
              </span>
            </div>
            <Link href="/memory" className="text-[var(--sw-ink)] hover:text-[#ff4d00] transition-colors">
              {t('审批策略 →', 'Approval policy →')}
            </Link>
          </div>
        ) : (
          <section className="border border-[#ff4d00]/60 bg-[var(--sw-surface)]">
            <div className="px-4 py-2.5 border-b border-[#ff4d00]/40 bg-[#ff4d00]/10 flex items-center justify-between">
              <div className="flex items-center gap-2 font-mono text-xs font-semibold text-[#ff4d00]">
                <ShieldAlert className="h-3.5 w-3.5" />
                <span>{t('待审批的发布', 'Releases awaiting approval')}</span>
              </div>
              <span className="font-mono text-xs font-semibold text-[#ff4d00]">{pending.length} PENDING</span>
            </div>

            <div className="divide-y divide-[var(--sw-line)]">
              {pending.map((rel: any) => {
                const dec = rel.decision || {};
                const dims = dec.dimensions || {};
                const safePct = Math.round((dec.auto_deploy_safe_probability || 0) * 100);
                const humanPct = Math.round((dec.needs_human_probability || 0) * 100);
                return (
                  <div key={rel.id} className="p-5 space-y-4 min-w-0">
                    <div className="flex flex-wrap items-start justify-between gap-4">
                      <div>
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-mono text-sm font-semibold text-[var(--sw-ink)]">{rel.project_path}</span>
                          <span className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2 py-0.5 font-mono text-xs uppercase text-[var(--sw-ink)]">
                            {rel.environment}
                          </span>
                          <span className={`px-2 py-0.5 font-mono text-xs uppercase ${statusPill(dec.overall_risk || 'high')}`}>
                            RISK:{(dec.overall_risk || 'high').toUpperCase()}
                          </span>
                        </div>
                        <ReleasePlan rel={rel}/>
                      </div>
                      <div className="flex items-center gap-2">
                        <button
                          disabled={!!busy||!dec.plan}
                          onClick={() => confirmApproval(rel,lang) &&
                            runAction(`app-${rel.id}`, async () => {
                              const deployed = await api.approveRelease(rel.id, t('从交付总览批准', 'Approved from Overview'));
                              if (deployed.status !== 'healthy') throw new Error(statusLabel(deployed.status, lang));
                              return dec.plan.kind==='canary'?t('已批准并启动灰度。','Canary approved and started.'):t(`已部署到 ${deployed.namespace}。`, `Deployed to ${deployed.namespace}.`);
                            })
                          }
                          className="sw-btn-signal px-3.5 py-2"
                        >
                          {busy === `app-${rel.id}` ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <CheckCircle2 className="h-3.5 w-3.5" />}
                          {t('批准并部署', 'Approve and deploy')}
                        </button>
                        <button
                          disabled={!!busy}
                          onClick={() =>
                            runAction(`rej-${rel.id}`, async () => {
                              await api.rejectRelease(rel.id, t('从交付总览拒绝', 'Rejected from Overview'));
                              return t(`已拒绝发布 ${rel.id}。`, `Rejected release ${rel.id}.`);
                            })
                          }
                          className="sw-btn-ghost px-3 py-2 hover:!border-rose-500 hover:!text-rose-400"
                        >
                          <XCircle className="h-3.5 w-3.5" /> {t('拒绝', 'REJECT')}
                        </button>
                      </div>
                    </div>

                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-px bg-[var(--sw-line)] border border-[var(--sw-line)]">
                      <div className="bg-[var(--sw-recess)] p-3 space-y-1.5">
                        <div className="flex justify-between font-mono text-xs">
                          <span className="text-[var(--sw-muted)]">{t('自动部署安全概率', 'Safe to deploy')}</span>
                          <span className="text-[var(--sw-ink)] tabular-nums">{safePct}%</span>
                        </div>
                        <div className="h-1 w-full bg-[var(--sw-line)]">
                          <div className="h-full bg-emerald-500" style={{ width: `${safePct}%` }} />
                        </div>
                      </div>
                      <div className="bg-[var(--sw-recess)] p-3 space-y-1.5">
                        <div className="flex justify-between font-mono text-xs">
                          <span className="text-[var(--sw-muted)]">{t('需要人工审批的概率', 'Needs approval')}</span>
                          <span className="text-[#ff4d00] tabular-nums">{humanPct}%</span>
                        </div>
                        <div className="h-1 w-full bg-[var(--sw-line)]">
                          <div className="h-full bg-[#ff4d00]" style={{ width: `${humanPct}%` }} />
                        </div>
                      </div>
                    </div>

                    <div className="flex flex-wrap gap-1.5">
                      {Object.entries(dims).map(([k, v]: [string, any]) => (
                        <span key={k} className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2 py-0.5 font-mono text-xs">
                          <span className="text-[var(--sw-muted)]">{k}=</span>
                          <span className="text-[var(--sw-ink)] uppercase font-semibold">{v?.choice || 'n/a'}</span>
                        </span>
                      ))}
                    </div>

                  </div>
                );
              })}
            </div>
          </section>
        )}

        {/* 05 // LIVE STREAMS */}
        <div className="grid grid-cols-1 lg:grid-cols-2 gap-5">
          <div className="sw-panel overflow-hidden">
            <div className="px-4 sm:px-5 py-4 border-b border-[var(--sw-line)] flex items-center justify-between">
              <div className="flex items-center gap-2 text-base font-semibold text-[var(--sw-ink)]">
                <GitPullRequest className="h-3.5 w-3.5 text-[#ff4d00]" />
                <span>{t('最近的 MR 审查', 'Recent MR reviews')}</span>
              </div>
              <Link href="/reviews" className="text-xs text-[var(--sw-muted)] hover:text-[#ff4d00]">
                {t('查看全部 →', 'View all →')}
              </Link>
            </div>
            <div className="divide-y divide-[var(--sw-line)]">
              {reviews.map((r: any) => (
                <button
                  key={r.id}
                  onClick={() => inspect('review', r.id)}
                  className="w-full text-left px-4 sm:px-5 py-4 hover:bg-[var(--sw-recess)] transition-colors flex items-start justify-between gap-3"
                >
                  <div className="min-w-0 space-y-1.5">
                    <div className="text-sm font-medium text-[var(--sw-ink)] truncate">
                      <span className="font-mono text-[#ff4d00] mr-1.5">!{r.mr_iid}</span>
                      {r.title}
                    </div>
                    <p className="text-[13px] leading-5 text-[var(--sw-muted)] line-clamp-2">{r.summary}</p>
                    <div className="text-xs break-words text-[var(--sw-muted)]">
                      {projectName(r.gitlab_project_id)} · {t('问题', 'Findings')} {r.status === 'completed' ? r.finding_count : '—'} · {fmtTime(r.created_at, lang)}
                    </div>
                  </div>
                  <span className={`shrink-0 px-2 py-0.5 text-xs ${statusPill(r.status === 'completed' ? r.verdict : r.status)}`}>
                    {statusLabel(r.status === 'completed' ? r.verdict : r.status, lang)}
                  </span>
                </button>
              ))}
              {reviews.length === 0 && (
                <div className="p-12 text-center text-sm text-[var(--sw-muted)]">{t('暂无审查记录', 'No reviews yet')}</div>
              )}
            </div>
          </div>

          <div className="sw-panel overflow-hidden">
            <div className="px-4 sm:px-5 py-4 border-b border-[var(--sw-line)] flex items-center justify-between">
              <div className="flex items-center gap-2 text-base font-semibold text-[var(--sw-ink)]">
                <Wrench className="h-3.5 w-3.5 text-emerald-500" />
                <span>{t('CI 诊断与修复', 'CI diagnosis and fixes')}</span>
              </div>
              <Link href="/reviews" className="text-xs text-[var(--sw-muted)] hover:text-[#ff4d00]">
                {t('查看全部 →', 'View all →')}
              </Link>
            </div>
            <div className="divide-y divide-[var(--sw-line)]">
              {heals.map((h: any) => (
                <button
                  key={h.id}
                  onClick={() => inspect('heal', h.id)}
                  className="w-full text-left px-4 sm:px-5 py-4 hover:bg-[var(--sw-recess)] transition-colors flex items-start justify-between gap-3"
                >
                  <div className="min-w-0 space-y-1.5">
                    <div className="text-sm font-medium text-[var(--sw-ink)] truncate">
                      <span className="font-mono">CI #{h.pipeline_id} · {h.job_name}</span>
                      {h.fix_mr_iid && <span className="ml-2 font-mono text-emerald-500">→ MR !{h.fix_mr_iid}</span>}
                    </div>
                    <p className="text-[13px] leading-5 text-[var(--sw-muted)] line-clamp-2">{h.root_cause}</p>
                    <div className="text-xs break-words text-[var(--sw-muted)]">
                      {projectName(h.gitlab_project_id)} · {fmtTime(h.created_at, lang)}
                    </div>
                  </div>
                  <span className={`shrink-0 px-2 py-0.5 text-xs ${statusPill(h.status)}`}>
                    {statusLabel(h.status, lang)}
                  </span>
                </button>
              ))}
              {heals.length === 0 && (
                <div className="p-12 text-center text-sm text-[var(--sw-muted)]">{t('暂无自愈记录', 'No CI repairs yet')}</div>
              )}
            </div>
          </div>
        </div>
        {primaryRepo && (
          <details className="sw-panel px-4 sm:px-6 py-4">
            <summary className="text-sm font-medium">{t('流程演练', 'Workflow checks')} <span className="sw-hint ml-1 break-all">· {primaryRepo.path_with_namespace}</span></summary>
            <div className="grid sm:grid-cols-2 gap-5 mt-4 border-t border-[var(--sw-line)] pt-4">
              <div className="flex flex-col items-start gap-3">
                <p className="sw-hint flex-1">{t('评估审批策略，不创建发布记录，也不修改集群。', 'Evaluate the release policy without creating a release or changing the cluster.')}</p>
                <button className="sw-btn-ghost px-3 h-10" disabled={!!busy}
                  onClick={() => runAction('sim-rel', async () => (await api.simulate(primaryRepo.gitlab_project_id, 'risky_release')).message)}>
                  <ShieldCheck size={16} />{t('演练审批', 'Preview approval')}
                </button>
              </div>
              <div className="flex flex-col items-start gap-3">
                <p className="sw-hint flex-1">{t('会在当前仓库创建真实分支和含预期失败的 MR，触发 CI 和审查。', 'Creates a real branch and MR with an intentional regression, triggering CI and a review.')}</p>
                <button className="sw-btn-ghost px-3 h-10" disabled={!!busy || tracking(`sim-${primaryRepo.gitlab_project_id}`)} onClick={() => {
                  const repo = primaryRepo.path_with_namespace;
                  if (!window.confirm(t(`确认在 ${repo} 创建包含预期回归的真实分支和 MR，并触发 CI？`,
                    `Create a real branch and MR with an intentional regression in ${repo} and trigger CI?`))) return;
                  runAction('sim-bug', async () => {
                    const res = await api.simulate(primaryRepo.gitlab_project_id, 'bug_mr');
                    track(res, `sim-${primaryRepo.gitlab_project_id}`);
                    return res.message;
                  });
                }}>
                  <GitPullRequest size={16} />{t('创建验证 MR', 'Create verification MR')}
                </button>
              </div>
            </div>
          </details>
        )}
        </>}
      </div>

      {/* Inspector Drawer */}
      {drawer && (
        <dialog ref={detailDialog} aria-labelledby="detail-title" onCancel={() => setDrawer(null)}
          className="sw-inspector" onClick={() => setDrawer(null)}>
          <div className="w-full max-w-2xl break-words bg-[var(--sw-surface)] h-full border-l border-[var(--sw-line)] overflow-y-auto" onClick={(e) => e.stopPropagation()}>
            <div className="px-6 py-4 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-start justify-between gap-4">
              <div>
                <div className="flex items-center gap-2 mb-1.5">
                  <span className={`px-2 py-0.5 font-mono text-xs ${statusPill(drawer.kind === 'review' && drawer.data.status === 'completed' ? drawer.data.verdict : drawer.data.status)}`}>
                    {statusLabel(drawer.kind === 'review' && drawer.data.status === 'completed' ? drawer.data.verdict : drawer.data.status, lang)}
                  </span>
                  <span className="sw-hint">
                    {t('耗时', 'Duration')} {(drawer.data.duration_ms / 1000).toFixed(1)}s
                  </span>
                </div>
                <h3 id="detail-title" className="text-base font-semibold text-[var(--sw-ink)]">
                  {drawer.kind === 'review'
                    ? `!${drawer.data.mr_iid} ${drawer.data.title}`
                    : `CI SELF-HEAL // PIPE #${drawer.data.pipeline_id} (${drawer.data.job_name})`}
                </h3>
              </div>
              <button aria-label={t('关闭详情', 'Close details')} onClick={() => setDrawer(null)} className="sw-icon-btn">
                <X className="h-4 w-4" />
              </button>
            </div>

            <div className="p-6 space-y-5">
              {toast?.type === 'err' && <p className="text-sm text-rose-600 dark:text-rose-400" role="alert">{toast.text}</p>}
              {drawer.kind === 'review' ? (
                <>
                  <p className="text-xs text-[var(--sw-ink)] leading-relaxed">{drawer.data.summary}</p>
                  <div className="flex flex-wrap items-center gap-2 pb-4 border-b border-[var(--sw-line)]">
                    {tracking(`fix-${drawer.data.id}`) && <span className="sw-hint">{t('正在修复此 MR…', 'Repair in progress…')}</span>}
                    {drawer.data.verdict==='blocked' && <p className="text-xs text-amber-700 dark:text-amber-400">{t('门禁已阻断，请处理失败检查并重新审查。','Merge blocked. Resolve failed checks and review again.')}</p>}
                    {drawer.data.is_latest===false && <Link className="underline" href="/reviews">{t('已有更新的审查，请打开最新结果','A newer review is available')}</Link>}
                    {!tracking(`fix-${drawer.data.id}`) && drawer.data.is_latest!==false && drawer.data.status === 'completed' && !['merged', 'closed'].includes(drawer.data.verdict) && (
                      <>
                        {(drawer.data.findings || []).length > 0 && (
                          <button
                            disabled={!!busy}
                            onClick={() =>
                              runAction(`fix-${drawer.data.id}`, async () => {
                                track(await api.aiFixReview(drawer.data.id), `fix-${drawer.data.id}`);
                                setDrawer(null);
                                return t(`已提交修复任务，MR !${drawer.data.mr_iid}`, `Fix queued for MR !${drawer.data.mr_iid}`);
                              })
                            }
                            className="sw-btn-signal px-3.5 py-2"
                          >
                            <Terminal className="h-3.5 w-3.5" /> {t('自动修复', 'Apply fixes')}
                          </button>
                        )}
                        <button
                          disabled={!!busy||drawer.data.verdict==='blocked'}
                          onClick={() =>
                            window.confirm(t(`确认合并 MR !${drawer.data.mr_iid}？`, `Merge MR !${drawer.data.mr_iid}?`)) && runAction(`merge-${drawer.data.id}`, async () => {
                              const merged = await api.mergeReviewMr(drawer.data.id, t(`通过 Shipwright 合并（${drawer.data.id}）`, `Merged via Shipwright (${drawer.data.id})`));
                              setDrawer(null);
                              if(merged.followup==='pending') return t('已合并，预览清理和索引等待调度。','Merged. Cleanup and indexing are pending.');
                              if(merged.followup==='needs_reconciliation') return t('代码平台已确认合并，本地记录待核对。请勿再次合并。','Merge confirmed. Verify the local record before proceeding.');
                              return t(`MR !${drawer.data.mr_iid} 已合并，预览清理已排队。`, `Merged MR !${drawer.data.mr_iid}. Preview cleanup queued.`);
                            })
                          }
                          className="sw-btn-ink px-3.5 py-2"
                        >
                          <GitMerge className="h-3.5 w-3.5" /> {t('批准合并', 'Approve and merge')}
                        </button>
                        <button
                          disabled={!!busy}
                          onClick={() =>
                            window.confirm(t(`确认关闭 MR !${drawer.data.mr_iid}？`, `Close MR !${drawer.data.mr_iid}?`)) && runAction(`close-${drawer.data.id}`, async () => {
                              await api.closeReviewMr(drawer.data.id, t('通过 Shipwright 关闭', 'Closed from Shipwright'));
                              setDrawer(null);
                              return t(`MR !${drawer.data.mr_iid} 已关闭，预览清理已排队。`, `Closed MR !${drawer.data.mr_iid}. Preview cleanup queued.`);
                            })
                          }
                          className="sw-btn-ghost px-3 py-2 hover:!border-rose-500 hover:!text-rose-400"
                        >
                          <XCircle className="h-3.5 w-3.5" /> {t('打回关闭', 'Close MR')}
                        </button>
                      </>
                    )}
                    {drawer.data.web_url && (
                      <a href={drawer.data.web_url} target="_blank" rel="noreferrer" className="sw-btn-ghost px-3 py-2">
                        {drawer.data.gitlab_project_id>=4e15?'GitHub':'GitLab'} <ExternalLink className="h-3.5 w-3.5" />
                      </a>
                    )}
                  </div>

                  <div className="sw-recess p-3.5 space-y-1 font-mono text-xs">
                    <div className="sw-kicker mb-1">{t('变更影响', 'Impact')}</div>
                    <div className="text-[var(--sw-ink)]">
                      {t('下游调用', 'Callers')} {(drawer.data.impact?.graph?.affected_files || []).map((x: any) => x.path).join(', ') || t('无', 'None')}
                    </div>
                    <div className="text-[var(--sw-muted)]">
                      {t('相关测试', 'Related tests')} {(drawer.data.impact?.graph?.related_tests || []).map((x: any) => x.path).join(', ') || t('无', 'None')}
                    </div>
                  </div>

                  <div className="space-y-2">
                    <div className="sw-kicker">{t('审查发现', 'Findings')} ({(drawer.data.findings || []).length})</div>
                    {(drawer.data.findings || []).map((f: any, idx: number) => (
                      <div key={idx} className="sw-recess p-3.5 space-y-1.5">
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex items-center gap-2 min-w-0">
                            <span className={`px-1.5 py-0.5 font-mono text-xs uppercase shrink-0 ${statusPill(f.severity)}`}>{f.severity}</span>
                            <span className="text-xs font-semibold text-[var(--sw-ink)] truncate">{f.title}</span>
                          </div>
                          <span className="font-mono text-xs text-[var(--sw-muted)] break-all">{f.file}:{f.line}</span>
                        </div>
                        {f.evidence && <pre className="whitespace-pre-wrap break-all rounded bg-[var(--sw-bg)] px-2 py-1.5 text-xs font-mono">{f.evidence}</pre>}
                        <p className="text-xs text-[var(--sw-muted)] leading-relaxed">{f.detail}</p>
                        {f.suggestion && (
                          <p className="font-mono text-xs text-emerald-400 border-l-2 border-emerald-500 pl-2.5">
                            {t('建议', 'Suggestion')} {f.suggestion}
                          </p>
                        )}
                      </div>
                    ))}
                  </div>
                </>
              ) : (
                <>
                  <div className="sw-recess p-3.5 space-y-1">
                    <div className="sw-kicker">{t('根因分析', 'Root cause')}</div>
                    <p className="text-xs text-[var(--sw-ink)] leading-relaxed">{drawer.data.root_cause}</p>
                  </div>

                  {drawer.data.fix_mr_url && (
                    <a href={drawer.data.fix_mr_url} target="_blank" rel="noreferrer" className="sw-btn-signal px-3.5 py-2">
                      {t('查看修复 MR', 'View fix MR')} !{drawer.data.fix_mr_iid} <ExternalLink className="h-3.5 w-3.5" />
                    </a>
                  )}

                  {drawer.data.patch_diff && (
                    <div className="space-y-1.5">
                      <div className="sw-kicker">{t('已验证的代码差异', 'Verified changes')}</div>
                      <DiffViewer diff={drawer.data.patch_diff} />
                    </div>
                  )}

                  {drawer.data.test_output && (
                    <div className="space-y-1.5">
                      <div className="sw-kicker">{t('沙箱测试日志', 'Sandbox test output')}</div>
                      <pre className="border border-[var(--sw-line)] bg-[#050507] text-zinc-300 p-3.5 text-xs font-mono overflow-x-auto whitespace-pre-wrap">
                        {drawer.data.test_output}
                      </pre>
                    </div>
                  )}
                </>
              )}
            </div>
          </div>
        </dialog>
      )}
    </AppShell>
  );
}
