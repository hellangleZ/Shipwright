'use client';
import React, { useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { api, ModelRole, ModelSettings } from '@/lib/api';
import { useI18n } from '@/lib/i18n';

export function Automation({ repos,active }: { repos: any[];active:boolean }) {
  const { t } = useI18n();
  const [pid, setPid] = useState(0);
  const [dirty, mark] = useState(false);
  useEffect(()=>{
    if(!dirty)return;
    const guard=(e:BeforeUnloadEvent)=>{e.preventDefault();e.returnValue=true;};
    const navigate=(e:MouseEvent)=>{
      const a=e.target instanceof Element?e.target.closest('a'):null;
      if(!a || a.target==='_blank'||e.metaKey||e.ctrlKey||a.pathname===location.pathname)return;
      if(!confirm(t('离开设置会丢失未保存的修改，是否放弃？','Leave settings and discard your unsaved changes?'))){
        e.preventDefault();
        e.stopPropagation();
      }
    };
    window.addEventListener('beforeunload',guard);
    document.addEventListener('click',navigate,true);
    return ()=>{window.removeEventListener('beforeunload',guard);document.removeEventListener('click',navigate,true);};
  },[dirty,t]);
  const models = useQuery({
    enabled:active,
    queryKey: ['model-settings'],
    queryFn: api.models,
  });
  const q = useQuery({
    queryKey: ['automation', pid],
    queryFn: () => api.options(pid),
    enabled: active && !!models.data?.editable,
    retry: false,
  });
  if ((!models.data && models.isError) || (!q.data && q.isError))
    return (
      <p role="alert">
        {t(
          '无法加载配置，请刷新重试。',
          'Failed to load settings. Refresh to retry.',
        )}
      </p>
    );
  if (models.data && !models.data.editable)
    return <p>{t('仅管理员可编辑', 'Administrator access required')}</p>;
  return (
    <div className="space-y-4">
      <label className="flex flex-wrap items-center gap-3 text-sm">
        {t('作用范围', 'Scope')}
        <select
          className="sw-field max-w-full"
          value={pid}
          onChange={(e) => {
            if (
              !dirty ||
              confirm(t('放弃尚未保存的修改？', 'Discard unsaved changes?'))
            ) {
              mark(false);
              setPid(Number(e.target.value));
            }
          }}
        >
          <option value={0}>{t('全局默认值', 'Global defaults')}</option>
          {repos.map((r) => (
            <option value={r.gitlab_project_id} key={r.id}>
              {r.path_with_namespace}
            </option>
          ))}
        </select>
      </label>
      {q.data && models.data ? (
        <Editor
          key={pid}
          pid={pid}
          init={q.data}
          models={models.data}
          mark={mark}
          dirty={dirty}
        />
      ) : (
        <p>{t('加载中…', 'Loading…')}</p>
      )}
    </div>
  );
}
function Editor({
  pid,
  init,
  models,
  mark,
  dirty,
}: {
  pid: number;
  init: any;
  models: ModelSettings;
  mark: (v: boolean) => void;
  dirty: boolean;
}) {
  const { t } = useI18n();
  const qc = useQueryClient();
  const [draft, set] = useState(init.settings),
    [rev, revision] = useState(init.revision),
    [busy, lock] = useState(false),
    [message, msg] = useState('');
  const [rates, prices] = useState(
    Object.keys(init.settings.rates).map(
      (k) => [k, ...init.settings.rates[k].map(String)] as string[],
    ),
  );
  const update = (patch: any) => {
    set({ ...draft, ...patch });
    mark(true);
    msg('');
  };
  const change = (k: string, key: string, value: any) =>
    update({ [k]: { ...draft[k], [key]: value } });
  const labels: Record<string, string> = {
    auto_deploy_min_confidence: t(
      '自动部署最低置信度',
      'Minimum deploy confidence',
    ),
    human_approval_threshold: t('人工审批阈值', 'Approval threshold'),
    require_prod_approval: t('生产需审批', 'Production approval'),
    auto_retry_flake: t('自动重试偶发失败', 'Retry flaky jobs'),
    auto_heal_regression: t('自动修复回归', 'Heal regressions'),
    auto_preview_mr: t('自动预览 MR / PR', 'Automatic previews'),
    block_on_failed_ci: t('CI 失败时拦截', 'Block failed CI'),
    enabled: t('启用监测', 'Monitor SLO'),
    prometheus_url: 'Prometheus URL',
    check_interval_secs: t('检查间隔（秒）', 'Interval (s)'),
    error_rate_threshold_pct: t('错误率上限 (%)', 'Error limit (%)'),
    p99_latency_ms_threshold: t('P99 延迟上限 (ms)', 'P99 limit (ms)'),
    consecutive_breaches_to_rollback: t(
      '触发回滚的连续超限次数',
      'Consecutive breaches',
    ),
    auto_rollback_enabled: t('自动回滚', 'Auto rollback'),
  };
  const roles: Record<ModelRole, string> = {
    review: t('审查', 'Review'),
    coding: t('编码', 'Coding'),
    decision: t('决策', 'Decision'),
    embedding: t('向量', 'Embedding'),
    rerank: t('重排', 'Rerank'),
  };
  const generative: ModelRole[] = ['review', 'coding'];
  function choice(group: string, role: ModelRole) {
    const c = draft[group][role];
    const active = draft.models[role] || models.active[role];
    const providers =
      models.providers?.filter(
        (p) =>
          p.configured &&
          p.roles.includes(role) &&
          (group !== 'fallback' || p.id !== active.provider),
      ) || [];
    return (
      <div
        key={role}
        className="grid gap-2 md:grid-cols-[100px_1fr_1fr_1fr] items-center"
      >
        <span>{roles[role]}</span>
        <select
          className="sw-field min-w-0"
          aria-label={group + ' ' + role}
          value={c?.provider || ''}
          onChange={(e) => {
            const provider = e.target.value;
            change(
              group,
              role,
              provider
                ? {
                    provider,
                    model: provider === active.provider ? active.model : '',
                    protocol: generative.includes(role) ? 'auto' : '',
                    effort: '',
                  }
                : undefined,
            );
          }}
        >
          <option value="">
            {group === 'fallback'
              ? t('关闭', 'Off')
              : t('继承', 'Inherit') + ' · ' + models.active[role].model}
          </option>
          {providers.map((p) => (
            <option key={p.id} value={p.id}>
              {p.label}
            </option>
          ))}
        </select>
        {c && (
          <>
            <input
              required
              aria-label={group + ' ' + role + ' model'}
              placeholder="Model ID"
              className="sw-field min-w-0"
              value={c.model}
              onChange={(e) =>
                change(group, role, { ...c, model: e.target.value })
              }
            />
            {generative.includes(role) && (
              <select
                className="sw-field min-w-0"
                aria-label={group + ' ' + role + ' protocol'}
                value={c.protocol}
                onChange={(e) =>
                  change(group, role, {
                    ...c,
                    protocol: e.target.value,
                    effort: '',
                  })
                }
              >
                <option value="auto">Auto</option>
                <option value="responses">Responses</option>
                <option value="claude">Claude Messages</option>
                <option value="chat">Chat Completions</option>
              </select>
            )}
          </>
        )}
      </div>
    );
  }
  async function save(e: React.FormEvent) {
    e.preventDefault();
    lock(true);
    msg('');
    try {
      const price = Object.fromEntries(
        rates.map(([k, i, o]) => [k.trim(), [Number(i), Number(o)]]),
      );
      if (Object.keys(price).length !== rates.length)
        throw Error(t('价格条目重复', 'Duplicate price entry'));
      const r = await api.saveOptions(pid, rev, { ...draft, rates: price });
      qc.setQueryData(['automation', pid], r);
      revision(r.revision);
      set(r.settings);
      mark(false);
      msg(
        t(
          '配置已保存，新任务将使用新配置。',
          'Saved. New jobs use this configuration.',
        ),
      );
    } catch (e) {
      msg(String(e));
    } finally {
      lock(false);
    }
  }
  return (
    <form onSubmit={save}>
      <fieldset disabled={busy} className="space-y-4 text-sm min-w-0">
        <section className="sw-panel p-4 space-y-3">
          <h2 className="font-semibold">
            {t('附加提示词', 'Additional instructions')}
          </h2>
          <p className="sw-hint">
            {t(
              '留空时继承默认提示词。输出语言由门户或仓库语言设置决定。',
              'Leave blank to inherit. Portal or repository settings determine the output language.',
            )}
          </p>
          <div className="grid gap-4 md:grid-cols-2">
            {generative.map((r) => (
              <label key={r}>
                {roles[r]}
                <textarea
                  className="sw-field w-full mt-2 min-h-32 py-2"
                  rows={5}
                  maxLength={6000}
                  value={draft.prompts[r] || ''}
                  placeholder={pid ? init.global_prompts[r] : ''}
                  onChange={(e) =>
                    change(
                      'prompts',
                      r,
                      e.target.value.trim() ? e.target.value : undefined,
                    )
                  }
                />
              </label>
            ))}
          </div>
        </section>
        {pid === 0 ? (
          <section className="sw-panel p-4 space-y-3">
            <h2 className="font-semibold">
              {t(
                '估算价格 · 美元 / 百万 Token',
                'Estimated cost · USD per million tokens',
              )}
            </h2>
            <p>
              {t(
                '按供应商 ID / 模型 ID 匹配，依次填写输入价和输出价。只对后续调用生效。',
                'Match provider ID/model ID. Enter input then output prices. Applies to future calls.',
              )}
            </p>
            {rates.map((row, i) => (
              <div className="flex flex-wrap gap-2" key={i}>
                {row.map((v, j) => (
                  <input
                    required
                    key={j}
                    aria-label={
                      ['Provider/model', 'Input USD', 'Output USD'][j]
                    }
                    className="sw-field min-w-0 flex-1"
                    placeholder={['provider/model', 'Input', 'Output'][j]}
                    type={j ? 'number' : 'text'}
                    pattern={j ? undefined : '.+/.+'}
                    min={0}
                    step="any"
                    value={v}
                    onChange={(e) => {
                      mark(true);
                      msg('');
                      prices(
                        rates.map((a, x) =>
                          x === i
                            ? a.map((b, y) => (y === j ? e.target.value : b))
                            : a,
                        ),
                      );
                    }}
                  />
                ))}
                <button
                  type="button"
                  className="sw-btn-ghost p-2"
                  onClick={() => {
                    prices(rates.filter((_, x) => x !== i));
                    mark(true);
                    msg('');
                  }}
                >
                  {t('移除', 'Remove')}
                </button>
              </div>
            ))}
            <button
              type="button"
              className="sw-btn-ghost p-2"
              onClick={() => {
                prices([...rates, ['', '', '']]);
                mark(true);
                msg('');
              }}
            >
              + {t('添加价格', 'Add price')}
            </button>
          </section>
        ) : (
          <>
            {['policy', 'slo'].map((k) => (
              <section key={k} className="sw-panel p-4 space-y-3">
                <label className="font-semibold">
                  <input
                    type="checkbox"
                    checked={!!draft[k]}
                    onChange={(e) =>
                      update({ [k]: e.target.checked ? init[k] : null })
                    }
                  />{' '}
                  {k === 'policy'
                    ? t('自定义门禁与自愈', 'Override gates and healing')
                    : t('自定义 SLO', 'Override SLO')}
                </label>
                <fieldset
                  disabled={!draft[k]}
                  className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3 disabled:opacity-60"
                >
                  {Object.entries(draft[k] || init[k]).map(([key, v]) => (
                    <label
                      key={key}
                      className="flex items-center gap-2 flex-wrap"
                    >
                      {typeof v === 'boolean' ? (
                        <>
                          <input
                            type="checkbox"
                            checked={v}
                            onChange={(e) => change(k, key, e.target.checked)}
                          />
                          {labels[key]}
                        </>
                      ) : (
                        <>
                          {labels[key]}
                          <input
                            className="sw-field w-full"
                            type={typeof v === 'number' ? 'number' : 'text'}
                            required={typeof v === 'number'}
                            min={0}
                            step="any"
                            value={String(v)}
                            onChange={(e) =>
                              change(
                                k,
                                key,
                                typeof v === 'number'
                                  ? Number(e.target.value)
                                  : e.target.value,
                              )
                            }
                          />
                        </>
                      )}
                    </label>
                  ))}
                </fieldset>
              </section>
            ))}
            <section className="sw-panel p-4 space-y-3">
              <h2 className="font-semibold">
                {t('仓库模型', 'Repository models')}
              </h2>
              {(Object.keys(roles) as ModelRole[]).map((role) =>
                choice('models', role),
              )}
              <h2 className="font-semibold">
                {t('备用供应商', 'Standby providers')}
              </h2>
              <p>
                {t(
                  '启用后，首次调用遇到临时故障时，仓库内容可能发送至所选备用供应商。',
                  'When enabled, an initial transient failure may send repository content to the selected standby provider.',
                )}
              </p>
              {generative.map((role) => choice('fallback', role))}
            </section>
          </>
        )}
        <div className="flex flex-wrap gap-3 items-center">
          <button disabled={!dirty || busy} className="sw-btn-signal px-4 py-2">
            {t('保存配置', 'Save configuration')}
          </button>
          <span role="status">{message}</span>
        </div>
      </fieldset>
    </form>
  );
}
