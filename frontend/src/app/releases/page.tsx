'use client';

import React, { useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  ExternalLink,
  History,
  Loader2,
  RefreshCw,
  Rocket,
  RotateCcw,
  ShieldAlert,
  Terminal,
  Trash2,
} from 'lucide-react';
import { AppShell } from '@/components/shell';
import { ReleasePlan,confirmApproval } from '@/components/release-plan';
import { api, fmtTime, statusLabel, statusPill } from '@/lib/api';
import { useI18n } from '@/lib/i18n';

function DeploymentDetails({id,revision}:{id:string;revision:string}) {
  const {t}=useI18n();
  const [open,toggle]=useState(false);
  const query=useQuery({queryKey:['release-detail',id,revision],queryFn:()=>api.releaseDetails(id),enabled:open});
  const rel=query.data;
  const pods=rel?.pod_status?.pods||[];
  const checks=rel?.smoke_result?.checks||[];
  return <details onToggle={e=>toggle(e.currentTarget.open)}>
    <summary className="cursor-pointer text-sm font-medium">{t('Pod、探针与日志','Pods, probes and logs')}</summary>
    {open && query.isFetching && <p className="sw-hint">{t('加载中…','Loading…')}</p>}
    {open && query.isError && <button className="text-sm underline" onClick={()=>query.refetch()}>{t('读取失败，重试','Failed to load. Retry')}</button>}
    {open && rel && <div className="space-y-2 mt-3">
      {!pods.length && !checks.length && !rel.pod_status?.logs_tail && <p className="sw-hint">{t('尚无运行记录','No runtime data yet')}</p>}
      {(pods.length > 0 || checks.length > 0) && (
        <div className="grid grid-cols-1 md:grid-cols-2 gap-px bg-[var(--sw-line)] border border-[var(--sw-line)] text-[13px]">
          <div className="bg-[var(--sw-recess)] p-3 space-y-1">
            <div className="sw-kicker mb-1">K3S PODS</div>
            {pods.map((p: any) => (
              <div key={p.name} className="flex justify-between gap-2 text-[var(--sw-ink)]">
                <span className="truncate">{p.name}</span>
                <span className={p.ready ? 'text-emerald-500 shrink-0' : 'text-amber-400 shrink-0'}>
                  {p.phase} · ready={String(p.ready)} · r={p.restarts}
                </span>
              </div>
            ))}
          </div>
          <div className="bg-[var(--sw-recess)] p-3 space-y-1">
            <div className="sw-kicker mb-1">HTTP SMOKE PROBES</div>
            {checks.map((c: any, i: number) => (
              <div key={i} className="flex justify-between gap-2 text-[var(--sw-ink)]">
                <span>GET {c.path}</span>
                <span className={c.ok ? 'text-emerald-500 shrink-0' : 'text-rose-400 shrink-0'}>
                  {c.ok ? `${c.status_code} · ${c.latency_ms}ms` : c.error || `HTTP ${c.status_code}`}
                </span>
              </div>
            ))}
          </div>
        </div>
      )}

      {rel.pod_status?.logs_tail && (
        <details className="border border-[var(--sw-line)] bg-[#050507] p-3">
          <summary className="text-[13px] text-zinc-400 cursor-pointer inline-flex items-center gap-1.5 hover:text-zinc-200">
            <Terminal className="h-3.5 w-3.5 text-[#ff4d00]" /> {t('查看真实 POD 日志', 'POD STDOUT / STDERR TAIL')}
          </summary>
          <pre className="mt-2 text-[11px] font-mono text-zinc-300 overflow-x-auto whitespace-pre-wrap">
            {rel.pod_status.logs_tail}
          </pre>
        </details>
      )}
    </div>}
  </details>;
}

export default function ReleasesPage() {
  const qc = useQueryClient();
  const { lang, t } = useI18n();
  const [selectedPid, setSelectedPid] = useState<number>(0);
  const [env, setEnv] = useState<'preview' | 'staging' | 'production'>('staging');
  const [gitRef, setGitRef] = useState('main');
  const [busy, setBusy] = useState<string | null>(null);
  const [msg, setMsg] = useState<{ type: 'ok' | 'err'; text: string } | null>(null);
  const [rollbackId, setRollbackId] = useState<string | null>(null);
  const [rollbackReason, setRollbackReason] = useState('');
  const [showHistory, setShowHistory] = useState(false);
  const [cfgOpen, setCfgOpen] = useState(false);
  const [cfgImage, setCfgImage] = useState('');
  const [cfgPort, setCfgPort] = useState(8000);
  const [cfgHealth, setCfgHealth] = useState('/health');
  const [canaryOpenId, setCanaryOpenId] = useState<string | null>(null);
  const [canaryRef, setCanaryRef] = useState('main');
  const [canaryWeight, setCanaryWeight] = useState(25);
  const [sloCfg, setSloCfg] = useState<any>(null);

  const { data: reposData } = useQuery({ queryKey: ['repos'], queryFn: () => api.repos() });
  const repos = reposData?.items || [];
  const targetRepo = repos.find((repo: any) => repo.gitlab_project_id === selectedPid);

  useEffect(() => {
    if (!selectedPid && repos.length > 0) {
      setSelectedPid(repos[0].gitlab_project_id);
      setGitRef(repos[0].default_branch || 'main');
    }
  }, [repos, selectedPid]);

  useEffect(() => {
    const r = repos.find((x: any) => x.gitlab_project_id === selectedPid);
    if (r) {
      setCfgImage(r.deploy_image || '');
      setCfgPort(r.deploy_port || 8000);
      setCfgHealth(r.health_path || '/health');
    }
  }, [selectedPid, repos]);

  const { data: relsData, isError: releaseError, refetch } = useQuery({
    queryKey: ['releases'],
    queryFn: () => api.releaseSummary(),
    refetchInterval: ({state})=>state.data?.transitions.some(r=>r.status==='deploying') ? 5000 : 30000,
  });
  const archived=useQuery({queryKey:['releases','history'],queryFn:()=>api.releaseHistory(),enabled:showHistory});
  const [lastChecks,setLastChecks]=useState<any[]>([]);
  const { data: sloCfgData } = useQuery({ queryKey: ['slo-cfg'], queryFn: () => api.getSloConfig() });
  const { data: sloSnapsData, refetch: refetchSlo } = useQuery({
    queryKey: ['slo-snaps'],
    queryFn: () => api.sloSnapshots(),
    refetchInterval: 15_000,
  });
  useEffect(() => {
    if (sloCfgData) setSloCfg(sloCfgData);
  }, [sloCfgData]);

  async function run(key: string, fn: () => Promise<string>) {
    if (busy) return;
    setBusy(key);
    setMsg(null);
    try {
      setMsg({ type: 'ok', text: await fn() });
    } catch (e: any) {
      setMsg({ type: 'err', text: e.message });
    } finally {
      refetch();
      qc.invalidateQueries({queryKey:['releases','history']});
      qc.invalidateQueries({ queryKey: ['overview'] });
      setBusy(null);
    }
  }

  const active = relsData?.active || [];
  const pending = relsData?.pending || [];
  const history = archived.data?.history || [];

  return (
    <AppShell>
      <div className="space-y-5">
        <div className="sw-panel px-5 py-4 flex flex-wrap items-center justify-between gap-4">
          <div>
            <h1 className="text-2xl font-semibold tracking-tight">{t('发布环境', 'Environments')}</h1>
            <p className="sw-hint mt-1">{t('选择仓库和版本发起发布。下方列出全部仓库的审批和运行环境。', 'Choose a repository and revision to deploy. Approvals and live environments cover all repositories.')}</p>
          </div>
          <div className="flex items-center gap-2">
            <button disabled={!targetRepo || !!busy} onClick={() => setCfgOpen((v) => !v)} className="sw-btn-ghost px-3.5 py-2">
              {cfgOpen ? t('收起镜像配置', 'HIDE CONFIG') : t('配置容器镜像/探针', 'DEPLOY CONFIG')}
            </button>
            <button onClick={() => { refetch(); refetchSlo(); }} className="sw-btn-ghost px-3.5 py-2">
              <RefreshCw className="h-3.5 w-3.5" /> {t('刷新列表', 'REFRESH')}
            </button>
          </div>
        </div>

        {releaseError && <p className="sw-hint" role="alert">{t('无法读取发布状态，请刷新重试。', 'Could not load releases. Please refresh.')}</p>}
        {reposData && !repos.length && <a className="block text-sm underline" href="/feed">{t('接入仓库后即可发布', 'Connect a repository to deploy')}</a>}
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

        {cfgOpen && targetRepo && (
          <form
            onSubmit={(e) => {
              e.preventDefault();
              run('save-cfg', async () => {
                const { repository } = await api.updateRepoConfig(selectedPid, {
                  deploy_image: cfgImage.trim() || null,
                  deploy_port: Number(cfgPort),
                  health_path: cfgHealth.trim() || '/health',
                });
                qc.invalidateQueries({ queryKey: ['repos'] });
                setCfgOpen(false);
                return t(
                  `已保存仓库 #${selectedPid} 部署配置（${repository.deploy_image ? `镜像 ${repository.deploy_image}` : '按提交读取 Helm 或源码包'} · :${repository.deploy_port}${repository.health_path}）`,
                  `SAVED REPO #${selectedPid} CONFIG (${repository.deploy_image || 'Helm or source bundle'} · :${repository.deploy_port}${repository.health_path})`
                );
              });
            }}
            className="sw-panel p-4 grid grid-cols-1 md:grid-cols-4 gap-3 items-end"
          >
            <div className="md:col-span-4 break-all text-sm">
              {t('正在配置', 'Deployment settings for')} <strong>{targetRepo.path_with_namespace}</strong>
            </div>
            <div className="md:col-span-2">
              <label className="block sw-kicker mb-1">
                {t('自定义容器镜像 (留空时查找 Helm 或源码包，支持 {short_sha})', 'CUSTOM CONTAINER IMAGE (BLANK = HELM OR SOURCE BUNDLE, SUPPORTS {short_sha})')}
              </label>
              <input
                value={cfgImage}
                onChange={(e) => setCfgImage(e.target.value)}
                placeholder={t('例如：registry.internal/my-service:{short_sha}', 'e.g. registry.internal/my-service:{short_sha}')}
                className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)]"
              />
            </div>
            <div>
              <label className="block sw-kicker mb-1">PORT &amp; HEALTH PATH</label>
              <div className="grid grid-cols-2 gap-1.5">
                <input
                  type="number" required min="1" max="65535" aria-label={t('端口', 'Port')}
                  value={cfgPort || ''}
                  onChange={(e) => setCfgPort(Number(e.target.value))}
                  className="rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 font-mono text-xs text-[var(--sw-ink)]"
                />
                <input
                  aria-label={t('健康路径', 'Health path')} value={cfgHealth}
                  onChange={(e) => setCfgHealth(e.target.value)}
                  className="rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 font-mono text-xs text-[var(--sw-ink)]"
                />
              </div>
            </div>
            <button type="submit" disabled={!!busy} className="sw-btn-signal py-2 px-4">
              {t('保存部署配置', 'SAVE CONFIG')}
            </button>
          </form>
        )}

        {/* Deploy Bar */}
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (!targetRepo || !gitRef.trim()) return;
            if (env === 'production' && !window.confirm(t(
                `确认将 ${targetRepo.path_with_namespace} 的 ${gitRef.trim()} 提交到生产环境的发布流程？`, `Submit ${targetRepo.path_with_namespace} at ${gitRef.trim()} for production deployment?`))) return;
            run('deploy', async () => {
              const rec = await api.createRelease({
                gitlab_project_id: selectedPid,
                environment: env,
                git_ref: gitRef.trim(),
              });
              if (['blocked', 'failed', 'degraded'].includes(rec.status)) {
                throw new Error([statusLabel(rec.status, lang), ...(rec.decision?.reasons || [])].join(' · '));
              }
              return `${rec.environment} #${rec.revision} · ${statusLabel(rec.status, lang)}`;
            });
          }}
          className="sw-panel p-4 grid grid-cols-1 md:grid-cols-5 gap-3 items-end"
        >
          <div>
            <label className="block sw-kicker mb-1" htmlFor="deploy-repo">{t('仓库', 'REPOSITORY')}</label>
            <select
              id="deploy-repo" value={selectedPid}
              disabled={!!busy} onChange={e => {
                const pid = Number(e.target.value);
                setSelectedPid(pid);
                setGitRef(repos.find((r: any) => r.gitlab_project_id === pid)?.default_branch || 'main');
              }}
              className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)]"
            >
              {repos.map((r: any) => (
                <option key={r.gitlab_project_id} value={r.gitlab_project_id}>{r.path_with_namespace}</option>
              ))}
            </select>
          </div>
          <div>
            <label className="block sw-kicker mb-1">{t('目标环境 // ENVIRONMENT', 'ENVIRONMENT')}</label>
            <select
              value={env}
              onChange={(e) => setEnv(e.target.value as any)}
              className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)]"
            >
              <option value="preview">preview (shipwright-previews)</option>
              <option value="staging">staging (shipwright-staging)</option>
              <option value="production">production (shipwright-prod)</option>
            </select>
          </div>
          <div>
            <label className="block sw-kicker mb-1">{t('分支 / SHA', 'BRANCH / SHA')}</label>
            <input
              value={gitRef}
              onChange={(e) => setGitRef(e.target.value)}
              className="w-full rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-2 font-mono text-xs text-[var(--sw-ink)]"
            />
          </div>
          <div>
            <label className="block sw-kicker mb-1">CI GATE</label>
            <p className="sw-recess border border-[var(--sw-line)] px-3 py-2 text-xs">
              {t('自动核对目标提交的 CI 流水线', 'CI for the resolved SHA')}
            </p>
          </div>
          <button type="submit" disabled={!!busy || !targetRepo || !gitRef.trim()} className="sw-btn-signal py-2 px-4">
            {busy === 'deploy' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Rocket className="h-3.5 w-3.5" />}
            {t('门禁评估并发布', 'EVALUATE & DEPLOY')}
          </button>
        </form>

        {relsData?.transitions.map(rel=><section className="sw-panel p-4 text-sm break-words" key={rel.id}>
          <strong>{rel.project_path} · {rel.environment} · REV#{rel.revision} · {statusLabel(rel.status,lang)}</strong>
          {rel.status==='needs_reconciliation' && <p className="mt-1 text-amber-700 dark:text-amber-400">
            {t('集群写入后未能确认当前版本。请核对部署、服务入口和镜像，必要时重新发布。','The active version is unconfirmed. Check the workload, service and image before redeploying.')}
            {' '}{rel.smoke_result?.error}
          </p>}
        </section>)}
        {pending.length > 0 && (
          <section className="border border-[#ff4d00]/50 bg-[var(--sw-surface)]">
            <div className="px-4 py-2 border-b border-[#ff4d00]/30 bg-[#ff4d00]/10 font-mono text-xs font-semibold text-[#ff4d00] flex items-center gap-2">
              <ShieldAlert className="h-3.5 w-3.5" /> {t(`待人工审批发布 (${pending.length})`, `WAITING HUMAN APPROVAL (${pending.length})`)}
            </div>
            <div className="divide-y divide-[var(--sw-line)]">
              {pending.map((rel: any) => (
                <div key={rel.id} className="p-4 flex flex-wrap items-center justify-between gap-4">
                  <div>
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-mono text-sm font-semibold text-[var(--sw-ink)]">{rel.project_path}</span>
                      <span className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2 py-0.5 text-xs uppercase">{rel.environment}</span>
                      <span className={`px-2 py-0.5 text-xs ${statusPill(rel.status)}`}>{statusLabel(rel.status, lang)}</span>
                    </div>
                    <ReleasePlan rel={rel}/>
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <button
                      disabled={!!busy||!rel.decision?.plan}
                      onClick={() => confirmApproval(rel,lang) &&
                        run(`app-${rel.id}`, async () => {
                          const r = await api.approveRelease(rel.id, t('从发布环境批准', 'Approved from Environments'));
                          if (r.status !== "healthy") throw new Error(r.status);
                          return rel.decision.plan.kind==='canary'?t('已批准并启动灰度。','Canary approved and started.'):t(`已部署至 ${r.namespace}。`,`Deployed to ${r.namespace}.`);
                        })
                      }
                      className="sw-btn-signal px-3.5 py-2"
                    >
                      <CheckCircle2 className="h-3.5 w-3.5" /> {t('批准部署', 'APPROVE & DEPLOY')}
                    </button>
                    <button
                      disabled={!!busy}
                      onClick={() => run(`rej-${rel.id}`, async () => { await api.rejectRelease(rel.id, t('拒绝发布', 'Rejected')); return `REJECTED ${rel.id}`; })}
                      className="sw-btn-ghost px-3 py-2 hover:!border-rose-500 hover:!text-rose-400"
                    >
                      {t('拒绝', 'REJECT')}
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </section>
        )}

        <section className="space-y-3">
          <div className="flex items-center justify-between">
            <span className="sw-kicker">{t(`当前活跃 K3S 环境 (${active.length})`, `ACTIVE K3S DEPLOYMENTS (${active.length})`)}</span>
            <span className="text-xs text-[var(--sw-muted)]">1 ROW PER UNIQUE DEPLOYMENT</span>
          </div>

          {active.length === 0 ? (
            <div className="sw-panel p-10 text-center font-mono text-xs text-[var(--sw-muted)]">
              {t('当前无运行中的 k3s 环境', 'NO LIVE K3S DEPLOYMENTS')}
            </div>
          ) : (
            <div className="space-y-3">
              {active.map((rel: any) => {

                const envBadge = rel.environment === 'preview' && rel.mr_iid ? `PREVIEW !${rel.mr_iid}` : rel.environment.toUpperCase();
                return (
                  <div key={rel.id} className="sw-panel">
                    <div className="px-4 py-3 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex flex-wrap items-start justify-between gap-3">
                      <div>
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-mono text-sm font-semibold text-[var(--sw-ink)]">{rel.project_path}</span>
                          <span className="bg-[var(--sw-ink)] text-[var(--sw-bg)] px-2 py-0.5 text-xs font-semibold">
                            {envBadge}
                          </span>
                          <span className={`px-2 py-0.5 text-xs ${statusPill(rel.status)}`}>{statusLabel(rel.status, lang)}</span>
                          <span className="text-xs text-[var(--sw-muted)]">REV#{rel.revision}</span>
                        </div>
                        <div className="text-xs text-[var(--sw-muted)] mt-1">
                          K8S={rel.namespace}/{rel.deployment_name} · REF={rel.git_ref} · SHA={(rel.commit_sha || '').slice(0, 10)} · {fmtTime(rel.updated_at, lang)}
                        </div>
                      </div>

                      <div className="flex flex-wrap items-center gap-1.5">
                        {rel.preview_url && (
                          <a href={rel.preview_url} target="_blank" rel="noreferrer" className="sw-btn-ink px-3 py-1.5">
                            {t('只读预览', 'Read-only preview')} <ExternalLink className="h-3 w-3" />
                          </a>
                        )}
                        <button
                          disabled={!!busy}
                          onClick={() => run(`ref-${rel.id}`, async () => { const updated = await api.refreshRelease(rel.id);
                            if (updated.status === 'degraded') throw new Error(t('环境未通过探活。', 'Health probe failed.'));
                            return `${rel.deployment_name} · ${statusLabel(updated.status, lang)}`; })}
                          className="sw-btn-ghost px-2.5 py-1.5"
                        >
                          <RefreshCw className={`h-3 w-3 ${busy === `ref-${rel.id}` ? 'animate-spin' : ''}`} /> {t('探活', 'PROBE')}
                        </button>
                        {rel.environment !== 'preview' && (
                          <>
                            <button
                              disabled={!!busy || rel.status !== 'healthy' || !!rel.smoke_result?.canary?.active}
                              onClick={() => { setRollbackId(null); setCanaryOpenId(canaryOpenId === rel.id ? null : rel.id); setCanaryRef(rel.git_ref || 'main'); }}
                              className="sw-btn-ghost px-2.5 py-1.5 hover:!border-[#ff4d00] hover:!text-[#ff4d00]"
                            >
                              {t('金丝雀灰度', 'CANARY')}
                            </button>
                            <button
                              disabled={!!busy || !['legacy','verified'].includes(rel.rollback_target) || !!rel.smoke_result?.canary?.active}
                              title={!rel.previous_release_id ? t('没有可恢复的历史版本', 'No previous revision to restore') : undefined}
                              onClick={() => { setCanaryOpenId(null); setRollbackReason(''); setRollbackId(rollbackId === rel.id ? null : rel.id); }}
                              className="sw-btn-ghost px-2.5 py-1.5 hover:!border-[#ff4d00] hover:!text-[#ff4d00]"
                            >
                              <RotateCcw className="h-3 w-3" /> {t('回滚', 'Rollback')}
                            </button>
                          </>
                        )}
                        {rel.environment === 'preview' && (
                          <button
                            disabled={!!busy}
                            onClick={() =>
                              window.confirm(t(`确认销毁预览环境 ${rel.deployment_name}？`, `Destroy preview ${rel.deployment_name}?`)) && run(`del-${rel.id}`, async () => {
                                await api.destroyPreview(rel.id);
                                return `DESTROYED ${rel.deployment_name}`;
                              })
                            }
                            className="sw-btn-ghost px-2.5 py-1.5 hover:!border-rose-500 hover:!text-rose-400"
                          >
                            {busy === `del-${rel.id}` ? <Loader2 className="h-3 w-3 animate-spin" /> : <Trash2 className="h-3 w-3" />}
                            {t('销毁', 'DESTROY')}
                          </button>
                        )}
                      </div>
                    </div>

                    <div className="p-4 space-y-3">
                      {rel.smoke_result?.needs_reconciliation && <p className="text-sm text-amber-700 dark:text-amber-400">{t('当前运行版本待核对，请先探活确认。','Live version unconfirmed. Probe to verify.')}</p>}
                      {rel.environment!=='preview' && <p className="text-xs text-[var(--sw-muted)]">
                        {rel.rollback_target==='verified'?t(`已验证回滚目标 · REV#${rel.previous_revision}`,`Verified rollback target · REV#${rel.previous_revision}`)
                        :rel.rollback_target==='legacy'?t('旧版本缺少制品快照，自动回滚不可用。手动恢复需要原提交的 Helm 镜像。','No verified snapshot. Automatic rollback unavailable. Manual staging restore requires the original Helm image.')
                        :rel.rollback_target==='missing'?t('缺少已验证的制品，无法回滚。','Rollback unavailable. No verified artifact.')
                        :t('没有可用的回滚目标。','No eligible rollback target.')}
                      </p>}
                      {rel.smoke_result?.canary?.active && (
                        <div className="border border-[#ff4d00]/50 bg-[#ff4d00]/10 p-3 space-y-2.5 font-mono text-xs">
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <span className="font-semibold text-[#ff4d00]">
                              CANARY ACTIVE // {rel.smoke_result.canary.canary_deployment} ({rel.smoke_result.canary.weight_pct}% TARGET · SHA {(rel.smoke_result.canary.canary_sha || '').slice(0, 8)})
                            </span>
                            <div className="flex items-center gap-2">
                              <button
                                disabled={!rel.smoke_result.canary.ready || rel.smoke_result.canary.cleanup_pending || !!busy}
                                onClick={() => run(`prom-${rel.id}`, async () => { const promoted = await api.promoteCanary(rel.id); if (promoted.status==='waiting_approval') return t('全量晋升等待审批，流量比例未变。','Promotion awaiting approval. Traffic share is unchanged.'); if (promoted.status !== 'healthy') throw new Error(promoted.status); return t('金丝雀已全量晋升至 100% 稳定版', 'Canary promoted to 100% stable'); })}
                                className="sw-btn-signal px-3 py-1 text-[10px]"
                              >
                                {t('全量晋升 100%', 'PROMOTE 100%')}
                              </button>
                              <button
                                disabled={!!busy}
                                onClick={() => run(`abort-${rel.id}`, async () => { await api.abortCanary(rel.id); return t('灰度资源已清理', 'Canary resources removed'); })}
                                className="sw-btn-ghost px-2.5 py-1 text-[10px] hover:!border-rose-500 hover:!text-rose-400"
                              >
                                {rel.smoke_result.canary.cleanup_pending ? t('重试清理', 'RETRY CLEANUP') : t('终止灰度', 'ABORT CANARY')}
                              </button>
                            </div>
                          </div>
                          <div className="space-y-1">
                            <div className="flex justify-between text-[10px] text-[var(--sw-muted)]">
                              <span>STABLE {100 - rel.smoke_result.canary.weight_pct}% ({rel.smoke_result.canary.stable_replicas} pod)</span>
                              <span className="text-[#ff4d00]">CANARY {rel.smoke_result.canary.weight_pct}% ({rel.smoke_result.canary.canary_replicas} pod)</span>
                            </div>
                            <div className="h-1.5 w-full bg-[var(--sw-recess)] flex">
                              <div className="h-full bg-emerald-500" style={{ width: `${100 - rel.smoke_result.canary.weight_pct}%` }} />
                              <div className="h-full bg-[#ff4d00]" style={{ width: `${rel.smoke_result.canary.weight_pct}%` }} />
                            </div>
                          </div>
                        </div>
                      )}

                      {canaryOpenId === rel.id && (
                        <div className="border border-[var(--sw-line)] bg-[var(--sw-recess)] p-3 flex flex-wrap gap-2 items-center font-mono text-xs">
                          <span className="sw-kicker">{t('灰度分支/SHA:', 'CANARY REF:')}</span>
                          <input value={canaryRef} onChange={(e) => setCanaryRef(e.target.value)} className="border border-[var(--sw-line)] bg-[var(--sw-surface)] px-2.5 py-1.5 text-xs text-[var(--sw-ink)]" />
                          <label>{t('HTTP 请求比例','HTTP request share')} <input type="number" min={1} max={99} value={canaryWeight} onChange={e=>setCanaryWeight(Number(e.target.value))} className="sw-field w-20" /> %</label>
<span>{t('限 HTTP，单次请求体上限 8 MiB，不支持 WebSocket','HTTP only · 8 MiB request limit · no WebSocket')}</span>
                          <button
                            disabled={!!busy || !canaryRef.trim() || !Number.isInteger(canaryWeight) || canaryWeight<1 || canaryWeight>99}
                            onClick={() =>
                              run(`can-${rel.id}`, async () => {
                                const canary = await api.startCanary(rel.id, canaryRef.trim(), canaryWeight);
                                if(canary.status==='waiting_approval'){setCanaryOpenId(null);return t('灰度等待审批，尚未分流。','Canary awaiting approval. No traffic routed.');}
                                if (!canary.smoke_result?.canary?.ready) throw new Error(t('灰度实例尚未就绪。', 'Canary is not ready.'));
                                setCanaryOpenId(null);
                                return t(`已启动 ${canaryWeight}% 金丝雀灰度发布 (${canaryRef})`, `Started ${canaryWeight}% Canary rollout (${canaryRef})`);
                              })
                            }
                            className="sw-btn-signal px-3 py-1.5"
                          >
                            {t('启动 k3s 灰度', 'LAUNCH CANARY')}
                          </button>
                        </div>
                      )}

                      {rollbackId === rel.id && (
                        <div className="border border-[#ff4d00]/50 bg-[#ff4d00]/10 p-3 flex flex-wrap gap-2 items-center">
                          <input
                            value={rollbackReason}
                            onChange={(e) => setRollbackReason(e.target.value)}
                            className="flex-1 min-w-[240px] rounded-[2px] border border-[var(--sw-line)] bg-[var(--sw-recess)] px-3 py-1.5 font-mono text-xs text-[var(--sw-ink)]"
                            placeholder={t('输入回滚原因（将写入 Neo4j + Qdrant 事故记忆）', 'Rollback reason (auto-ingested into Neo4j + Qdrant memory)')}
                          />
                          <button
                            disabled={!!busy || !rollbackReason.trim()}
                            onClick={() =>
                              run(`rb-${rel.id}`, async () => {
                                const out = await api.rollbackRelease(rel.id, rollbackReason.trim());
                                if (out.restored_release?.status !== 'healthy') throw new Error(t('恢复未验证', 'Unverified recovery'));
                                setRollbackId(null);
                                qc.invalidateQueries({ queryKey: ['memory-stats'] });
                                return `ROLLED BACK -> rev#${out.restored_release?.revision} | INCIDENT ${out.incident_recorded?.id || 'PENDING'}`;
                              })
                            }
                            className="sw-btn-signal px-3 py-1.5"
                          >
                            {t('确认真实回滚', 'CONFIRM ROLLBACK')}
                          </button>
                        </div>
                      )}

                      <DeploymentDetails id={rel.id} revision={rel.updated_at}/>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </section>

        {/* Runtime SLO Watchdog & Auto-Rollback Panel */}
        <section className="sw-panel">
          <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex flex-wrap items-center justify-between gap-2">
            <span className="text-[13px] font-semibold text-[var(--sw-ink)]">
              {t('SLO 巡检与自动回滚', 'SLO checks and automatic rollback')}
            </span>
            <button
              disabled={!!busy}
              title={t('巡检全局或仓库配置中已启用的环境','Check environments enabled by global or repository settings')}
              onClick={() =>
                run('eval-slo', async () => {
                  const res = await api.evaluateSlo(false);
                  setLastChecks(res.items||[]);
                  const failed = res.items?.find((row: any) => ['rollback_failed', 'rollback_skipped'].includes(row.action_taken));
                  if (failed) throw new Error(failed.detail);
                  return t(`SLO 实时巡检完成，共评估 ${(res.items || []).length} 个活跃环境`, `SLO probe evaluated ${(res.items || []).length} live environment(s)`);
                })
              }
              className="sw-btn-ink px-3 py-1 text-[10px]"
            >
              {busy === 'eval-slo' ? t('巡检中...', 'PROBING...') : t('立即巡检', 'Run checks')}
            </button>
          </div>

          <div className="px-4 py-2 text-xs text-[var(--sw-muted)]" aria-live="polite">
            {t('手动巡检仅查看当前读数，不累计异常次数或执行回滚。','Manual checks are read-only and never count toward automatic rollback.')}
            {lastChecks.map(row=><p className="mt-1" key={row.release_id}>{row.deployment_name} · {row.breached?t('超限','Threshold breached'):t('正常','OK')} · {t('探针失败','Probe failures')} {row.failed_probes}/5</p>)}
          </div>
          {sloCfg && (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                run('save-slo', async () => {
                  const saved = await api.saveSloConfig({
                    ...sloCfg,
                    check_interval_secs: Number(sloCfg.check_interval_secs),
                    error_rate_threshold_pct: Number(sloCfg.error_rate_threshold_pct),
                    p99_latency_ms_threshold: Number(sloCfg.p99_latency_ms_threshold),
                    consecutive_breaches_to_rollback: Number(sloCfg.consecutive_breaches_to_rollback),
                  });
                  setSloCfg(saved);
                  qc.setQueryData(['slo-cfg'], saved);
                  return t('SLO 巡检配置已保存。', 'SLO settings saved.');
                });
              }}
              className="p-4 border-b border-[var(--sw-line)] grid grid-cols-1 md:grid-cols-6 gap-2.5 items-end font-mono text-xs"
            >
              <div className="md:col-span-2">
                <label className="block sw-kicker mb-1">PROMETHEUS URL (OPTIONAL)</label>
                <input value={sloCfg.prometheus_url || ''} onChange={(e) => setSloCfg({ ...sloCfg, prometheus_url: e.target.value })} placeholder="http://prometheus:9090" className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]" />
              </div>
              <div>
                <label htmlFor="slo-error" className="sw-label">{t('错误率上限 %', 'Max error rate %')}</label>
                <input type="number" required min="0" max="100" step="any" id="slo-error" value={sloCfg.error_rate_threshold_pct ?? 5} onChange={(e) => setSloCfg({ ...sloCfg, error_rate_threshold_pct: e.target.value })} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]" />
              </div>
              <div>
                <label htmlFor="slo-p99" className="sw-label">{t('P99 上限（毫秒）', 'Max P99 (ms)')}</label>
                <input type="number" required min="0.01" step="any" id="slo-p99" value={sloCfg.p99_latency_ms_threshold ?? 800} onChange={(e) => setSloCfg({ ...sloCfg, p99_latency_ms_threshold: e.target.value })} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]" />
              </div>
              <label className="flex items-center gap-1.5 pb-1.5 text-[11px] font-sans text-[var(--sw-ink)]">
                <input type="checkbox" className="accent-[#ff4d00]" checked={!!sloCfg.auto_rollback_enabled} onChange={(e) => setSloCfg({ ...sloCfg, auto_rollback_enabled: e.target.checked })} />
                {t('超限自动回滚', 'Auto-Rollback')}
              </label>
              <label className="flex items-center gap-2 pb-2 text-sm">
                <input type="checkbox" className="accent-[#ff4d00]" checked={!!sloCfg.enabled} onChange={e => setSloCfg({ ...sloCfg, enabled: e.target.checked })} />
                {t('启用巡检', 'Enable checks')}
              </label>
              <label className="md:col-span-2 text-sm">
                {t('巡检间隔（15 至 3600 秒）', 'Interval (15 to 3600 s)')}
                <input id="slo-interval" type="number" className="sw-field mt-1" min="15" max="3600" required
                  value={sloCfg.check_interval_secs ?? 60} onChange={e => setSloCfg({ ...sloCfg, check_interval_secs: e.target.value })} />
              </label>
              <label className="md:col-span-2 text-sm">
                {t('触发回滚的连续超限次数', 'Breaches before rollback')}
                <input id="slo-count" type="number" className="sw-field mt-1" min="1" required
                  value={sloCfg.consecutive_breaches_to_rollback ?? 2} onChange={e => setSloCfg({ ...sloCfg, consecutive_breaches_to_rollback: e.target.value })} />
              </label>
              <button type="submit" disabled={!!busy} className="sw-btn-signal h-10 px-4 md:col-span-2">
                {t('保存阈值', 'SAVE SLO')}
              </button>
            </form>
          )}

          <div className="divide-y divide-[var(--sw-line)] text-[13px] max-h-56 overflow-y-auto">
            {(sloSnapsData?.items || []).slice(0, 10).map((sn: any) => (
              <div key={sn.id} className="px-4 py-2 flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-2.5">
                  <span className="text-[var(--sw-muted)]">{fmtTime(sn.created_at, lang)}</span>
                  <span className="text-[var(--sw-ink)] font-semibold">{sn.deployment_name}</span>
                  <span className="text-[var(--sw-muted)]">({sn.environment})</span>
                  <span className={sn.breached ? 'text-rose-400' : 'text-emerald-500'}>
                    ERR={sn.error_rate_pct}% · PROBE MAX={sn.probe_max_ms == null ? '—' : `${Math.round(sn.probe_max_ms)}ms`} · P99={sn.p99_latency_ms == null ? '—' : `${Math.round(sn.p99_latency_ms)}ms`}
                  </span>
                </div>
                <span className={`px-1.5 py-0.5 text-[10px] ${statusPill(sn.breached ? 'failed' : 'success')}`}>
                  {sn.action_taken.toUpperCase()}
                </span>
              </div>
            ))}
            {(sloSnapsData?.items || []).length === 0 && (
              <div className="p-6 text-center text-[var(--sw-muted)]">{t('暂无巡检记录。P99 需要 Prometheus 请求直方图至少 100 个样本。', 'P99 requires at least 100 requests in the Prometheus histogram.')}</div>
            )}
          </div>
        </section>

        <section className="sw-panel">
          <button
            onClick={() => setShowHistory((v) => !v)}
            className="w-full px-4 py-3 flex items-center justify-between text-left hover:bg-[var(--sw-recess)] transition-colors"
          >
            <div className="flex items-center gap-2 font-mono text-xs text-[var(--sw-ink)]">
              <History className="h-3.5 w-3.5 text-[var(--sw-muted)]" />
              <span>{t('发布历史、回滚与过期审批','Release history, rollbacks and expired approvals')}{showHistory && ` (${history.length})`}</span>
            </div>
            {showHistory ? <ChevronDown className="h-4 w-4 text-[var(--sw-muted)]" /> : <ChevronRight className="h-4 w-4 text-[var(--sw-muted)]" />}
          </button>

          {showHistory && (
            <div className="border-t border-[var(--sw-line)] divide-y divide-[var(--sw-line)] text-[13px]">
              {archived.isFetching&&<p className="p-4">{t('加载中…','Loading…')}</p>}
              {archived.isError&&<button className="p-4 underline" onClick={()=>archived.refetch()}>{t('加载失败，重试','Failed to load. Retry')}</button>}
              {history.map((r: any) => (
                <div key={r.id} className="px-4 py-2 flex flex-wrap items-center justify-between gap-2">
                  <div className="flex flex-wrap items-center gap-2.5">
                    <span className="text-[var(--sw-muted)]">{fmtTime(r.updated_at, lang)}</span>
                    <span className="font-semibold break-all">{r.project_path}</span>
                    {r.status==='expired' && <span>{t('需要重新申请','Resubmit for approval')}</span>}
                    <span className="text-[var(--sw-ink)]">{r.environment}{r.mr_iid ? ` !${r.mr_iid}` : ''}</span>
                    <span className="text-[var(--sw-muted)]">rev#{r.revision}</span>
                    <span className="text-[var(--sw-muted)]">{(r.commit_sha || '').slice(0, 8)}</span>
                  </div>
                  <span className={`px-1.5 py-0.5 text-[10px] ${statusPill(r.status)}`}>{statusLabel(r.status, lang)}</span>
                </div>
              ))}
            </div>
          )}
        </section>
      </div>
    </AppShell>
  );
}
