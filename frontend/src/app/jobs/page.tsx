'use client';
import React, { useEffect, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { AppShell } from '@/components/shell';
import { api, fmtTime } from '@/lib/api';
import { useI18n } from '@/lib/i18n';

function Timeline({
  job,
  admin,
  refresh,
}: {
  job: any;
  admin: boolean;
  refresh: (id?: string) => void;
}) {
  const { lang, t } = useI18n();
  const [rows, setRows] = useState<any[]>([]),
    [note, setNote] = useState(''),
    [busy, setBusy] = useState(false),
    [error, setError] = useState(''),
    [offline, setOffline] = useState(false);
  useEffect(() => {
    let alive = true,
      after = 0,
      timer: ReturnType<typeof setTimeout>;
    async function poll() {
      try {
        const r = await api.events(job.id, after);
        if (!alive) return;
        setOffline(false);
        if (r.items.length) {
          after = r.items[r.items.length - 1].seq;
          setRows((prev) => prev.concat(r.items).slice(-1000));
        }
        if (r.items.length === 250 || ['queued', 'running'].includes(r.state))
          timer = setTimeout(poll, r.items.length === 250 ? 10 : 1000);
      } catch {
        if (alive) {
          setOffline(true);
          timer = setTimeout(poll, 4000);
        }
      }
    }
    poll();
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [job.id]);
  const retry =
    job.state === 'failed' &&
    job.safe &&
    !job.retried_as &&
    [
      'index',
      'diagnose',
      'pipeline',
      'cleanup',
      'delivery',
      'slo',
      'maintenance',
    ].includes(job.kind);
  const reconcile = job.state === 'uncertain' && !job.resolution;
  async function act(action: string) {
    if (
      !window.confirm(
        action === 'retry'
          ? t('创建一条新的重试任务？', 'Create a retry job?')
          : t(
              '确认已核对外部结果？操作会记录到审计日志。',
              'Verified the external outcome? This decision will be audited.',
            ),
      )
    )
      return;
    setBusy(true);
    setError('');
    try {
      const r = await api.jobAction(job.id, action, note);
      refresh(action === 'retry' ? r.id : undefined);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="p-4 space-y-3 text-xs bg-[var(--sw-recess)] [overflow-wrap:anywhere]">
      <div className="font-mono">
        {job.id} · {job.actor} · {job.lang} · {job.attempt}/{job.max_attempts}
      </div>
      {job.error && <p className="text-rose-500">{job.error}</p>}
      {job.retried_as && (
        <a className="underline" href={'/jobs?q=' + job.retried_as}>
          {t('重试任务', 'Retry')} {job.retried_as}
        </a>
      )}
      {job.resolution && (
        <p>
          {job.resolution.action} · {job.resolution.actor} ·{' '}
          {job.resolution.note}
        </p>
      )}
      <div
        className="max-h-72 overflow-auto bg-zinc-950 text-zinc-200 p-3 font-mono space-y-1"
        role="log"
      >
        {rows.map((r) => (
          <div key={r.seq}>
            <span className="text-zinc-400">
              {fmtTime(r.created_at, lang)}{' '}
            </span>
            <span className="text-orange-300">{r.category}</span> {r.message}
          </div>
        ))}
        {!rows.length && t('暂无执行事件', 'No execution events yet')}
        {offline && (
          <p>{t('连接中断，正在重连', 'Disconnected, reconnecting')}</p>
        )}
      </div>
      {admin && (retry || reconcile) && (
        <div className="flex gap-2 flex-wrap">
          {reconcile && (
            <p className="w-full">
              {t(
                '请先核对外部平台。记录结论不会重新执行任务。',
                'Verify the external system first. Recording a decision will not rerun this job.',
              )}
            </p>
          )}
          <input
            className="sw-field flex-1 min-w-0"
            maxLength={600}
            value={note}
            placeholder={t('填写操作原因', 'Reason for this action')}
            onChange={(e) => setNote(e.target.value)}
          />
          {(retry ? ['retry'] : ['confirmed', 'not_applied']).map((a) => (
            <button
              className="sw-btn-ink px-3 py-2"
              key={a}
              disabled={busy || !note.trim()}
              onClick={() => act(a)}
            >
              {a === 'retry'
                ? t('重试', 'Retry')
                : a === 'confirmed'
                  ? t('已生效', 'Applied')
                  : t('未生效', 'Not applied')}
            </button>
          ))}
        </div>
      )}
      {error && <p role="alert">{error}</p>}
    </div>
  );
}

export default function Jobs() {
  const { lang, t } = useI18n();
  const [settled,setSettled]=useState('');
  const [purpose,setPurpose]=useState('business');
  const [q, setQ] = useState(''),
    [state, setState] = useState(''),
    [pid, setPid] = useState(''),
    [before, page] = useState(''),
    [open, setOpen] = useState(''),
    [usage, setUsage] = useState(false),
    [windowDays, setWindowDays] = useState(''),
    [days, setDays] = useState('7');
  useEffect(() => {
    const v = new URLSearchParams(location.search).get('q') || '';
    setState(new URLSearchParams(location.search).get('state') || '');
    setQ(v);
    setSettled(v);
    setOpen(v);
  }, []);
  const repos = useQuery({ queryKey: ['repos'], queryFn: api.repos });
  useEffect(()=>{
    if(q===settled) return;
    const timer=window.setTimeout(()=>setSettled(q),300);
    return ()=>window.clearTimeout(timer);
  },[q,settled]);
  const query = new URLSearchParams({ q:settled.trim(), state });
  if (pid) query.set('pid', pid);
  if (windowDays) query.set('days', windowDays);
  if (before) query.set('before', before);
  const list = useQuery({
    queryKey: ['jobs', query.toString()],
    enabled:q===settled && !usage,
    queryFn: ({signal}) => api.jobs(query.toString(),signal),
    refetchInterval: ({state})=> usage || !!before || q!==settled ? false :
      state.data?.items.some(job=>job.state==='running'||job.state==='queued') ? 3000 : 30000,
  });
  const costs = useQuery({
    queryKey: ['usage', pid, days,purpose],
    queryFn: () => api.usage('days=' + days + '&purpose='+purpose+(pid ? '&pid=' + pid : '')),
    enabled: usage,
    refetchInterval: 15000,
  });
  const states: Record<string, string> = {
    '': t('全部状态', 'All states'),
    queued: t('排队中', 'Queued'),
    running: t('执行中', 'Running'),
    succeeded: t('成功', 'Succeeded'),
    failed: t('失败', 'Failed'),
    recent_failed: t('近 24 小时失败', 'Failed in 24h'),
    uncertain: t('待核对', 'Uncertain'),
    resolved: t('已核对', 'Resolved'),
  };
  return (
    <AppShell>
      <div className="max-w-6xl mx-auto space-y-4">
        <div className="flex justify-between items-center gap-3">
          <h1 className="text-xl font-semibold">
            {usage ? t('模型用量', 'Model usage') : t('任务中心', 'Jobs')}
          </h1>
          {(usage || list.data?.admin) && (
            <button
              className="sw-btn-ghost px-3 py-2 text-xs"
              onClick={() => setUsage(!usage)}
            >
              {usage
                ? t('返回任务', 'Back to jobs')
                : t('模型用量', 'Model usage')}
            </button>
          )}
        </div>
        <div className="flex flex-wrap gap-2 text-sm">
          <select
            aria-label={t('仓库', 'Repository')}
            className="sw-field max-w-full sm:!w-auto sm:max-w-xs"
            value={pid}
            onChange={(e) => {
              setPid(e.target.value);
              page('');
            }}
          >
            <option value="">{t('全部仓库', 'All repositories')}</option>
            {repos.data?.items.map((r) => (
              <option key={r.id} value={r.gitlab_project_id}>
                {r.path_with_namespace}
              </option>
            ))}
          </select>
          {usage && <select aria-label={t('调用来源','Call source')} className="sw-field sm:!w-auto" value={purpose} onChange={e=>setPurpose(e.target.value)}>
            <option value="business">{t('业务任务与检索','Tasks and retrieval')}</option>
            <option value="system">{t('服务检查与模型测试','Health and model tests')}</option>
            <option value="legacy">{t('历史未分类','Unclassified history')}</option>
            <option value="all">{t('全部来源','All sources')}</option>
          </select>}
          {!usage && (
            <select
              className="sw-field sm:!w-auto"
              aria-label={t('最近更新', 'Last updated')}
              value={windowDays}
              onChange={(e) => {
                setWindowDays(e.target.value);
                page('');
              }}
            >
              <option value="">{t('全部时间', 'Any time')}</option>
              {[1, 7, 30].map((n) => (
                <option key={n} value={n}>
                  {t('最近', 'Last ')}
                  {n}
                  {t('天', ' days')}
                </option>
              ))}
            </select>
          )}
          {usage ? (
            <select
              className="sw-field sm:!w-auto"
              aria-label={t('统计周期', 'Period')}
              value={days}
              onChange={(e) => setDays(e.target.value)}
            >
              {[1, 7, 30, 90].map((n) => (
                <option key={n} value={n}>
                  {n} {t('天', 'days')}
                </option>
              ))}
            </select>
          ) : (
            <>
              <select
                className="sw-field sm:!w-auto"
                aria-label={t('状态', 'Status')}
                value={state}
                onChange={(e) => {
                  setState(e.target.value);
                  page('');
                }}
              >
                {Object.entries(states).map(([k, v]) => (
                  <option key={k} value={k}>
                    {v}
                  </option>
                ))}
              </select>
              <input
                className="sw-field flex-1 min-w-0"
                placeholder={t(
                  '搜索任务 ID、操作人或类型',
                  'Search by ID, actor or kind',
                )}
                value={q}
                onChange={(e) => {
                  setQ(e.target.value);
                  page('');
                }}
              />
            </>
          )}
        </div>
        {(list.isError || (usage && costs.isError)) && (
          <div role="alert">
            {t(
              '加载失败，请刷新重试',
              'Could not load data. Refresh to retry.',
            )}
          </div>
        )}
        {(usage ? costs : list).isLoading && <p>{t('加载中…', 'Loading…')}</p>}
        {(usage ? costs : list).data?.items.length === 0 && (
          <p className="sw-hint">{t('暂无匹配记录', 'No matching records')}</p>
        )}
        {usage ? (
          <div className="sw-panel overflow-auto">
            <table className="w-full text-xs whitespace-nowrap text-left">
              <thead>
                <tr>
                  {[
                    t('模型 / 角色', 'Model / role'),
                    t('来源','Source'),
                    t('服务请求','HTTP requests'),
                    t('调用 / 失败', 'Calls / failed'),
                    'P95 ms',
                    t('输入 / 输出 / 缓存', 'Input / output / cached'),
                    t('估算 USD', 'Est. USD'),
                    t('已计价', 'Priced'),
                  ].map((x) => (
                    <th className="p-3" key={x}>
                      {x}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {costs.data?.items.map((x, i) => (
                  <tr key={i} className="border-t border-[var(--sw-line)]">
                    {[
                      x.provider +
                        '/' +
                        x.model +
                        ' · ' +
                        x.role +
                        ' · ' +
                        x.protocol,
                      ({health:t('服务检查','Health'),test:t('配置测试','Test'),retrieval:t('检索','Retrieval'),task:t('任务','Task'),legacy:t('未分类','Unclassified')} as Record<string,string>)[x.purpose] || '—',
                      x.requests ?? '—',
                      x.calls +
                        ' / ' +
                        x.failed +
                        ' (' +
                        ((100 * x.failed) / x.calls).toFixed(1) +
                        '%)',
                      x.p95,
                      [x.input, x.output, x.cached]
                        .map((v) => v ?? '—')
                        .join(' / '),
                      x.usd == null ? '—' : Number(x.usd).toFixed(6),
                      x.priced + '/' + x.calls,
                    ].map((v, j) => (
                      <td className="p-3" key={j}>
                        {v}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
            <a
              className="block p-3 text-xs underline"
              href="/settings#automation"
            >
              {t('配置每百万 Token 价格', 'Set prices per million tokens')}
            </a>
          </div>
        ) : (
          <>
            <div className="sw-panel divide-y divide-[var(--sw-line)]">
              {list.data?.items.map((j) => (
                <div key={j.id}>
                  <button
                    aria-expanded={open === j.id}
                    onClick={() => setOpen(open === j.id ? '' : j.id)}
                    className="w-full p-4 flex flex-wrap text-left items-center gap-3 text-xs hover:bg-[var(--sw-recess)]"
                  >
                    <span className="font-semibold text-sm w-28">{j.kind}</span>
                    <span className="flex-1 min-w-32 [overflow-wrap:anywhere] font-mono">
                      {j.scope}
                      <small className="block text-[var(--sw-muted)]">
                        {j.id}
                      </small>
                    </span>
                    <span
                      className={
                        j.state === 'failed' ? 'text-rose-500' : 'font-medium'
                      }
                    >
                      {states[j.resolution ? 'resolved' : j.state] || j.state}
                    </span>
                    <span>
                      {fmtTime(j.updated_at, lang)} {open === j.id ? '−' : '+'}
                    </span>
                  </button>
                  {j.id === open && (
                    <Timeline
                      job={j}
                      admin={!!list.data?.admin}
                      refresh={(id) => {
                        if (id) {
                          setQ(id);
                          setOpen(id);
                          setState('');
                          page('');
                        }
                        list.refetch();
                      }}
                    />
                  )}
                </div>
              ))}
            </div>
            <div className="flex gap-2 text-xs">
              {before && (
                <button className="sw-btn-ghost p-2" onClick={() => page('')}>
                  {t('最新任务', 'Latest')}
                </button>
              )}
              {list.data?.items.length === 50 && (
                <button
                  className="sw-btn-ghost p-2"
                  onClick={() => page(String(list.data?.items[49]?.seq ?? ''))}
                >
                  {t('更早任务', 'Older')}
                </button>
              )}
            </div>
          </>
        )}
      </div>
    </AppShell>
  );
}
