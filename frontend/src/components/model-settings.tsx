'use client';

import React, { useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  ArrowDownToLine, Braces, CheckCircle2, ChevronRight, CircleAlert, Code2, FileSearch,
  Languages, Layers, Loader2, LockKeyhole, Plug, RotateCcw, Save, ShieldCheck, SlidersHorizontal,
} from 'lucide-react';
import {
  api, ApiError, fmtTime, ModelChoice, ModelOverrides, ModelProtocol, ModelRole, ModelSettings, Provider,
} from '@/lib/api';
import { Lang, useI18n } from '@/lib/i18n';

type Repo = { gitlab_project_id: number; path_with_namespace: string };
type Draft = { overrides: ModelOverrides; auto: Lang; repos: Record<string, Lang> };
type Message = { text: string; ok?: boolean; conflict?: boolean };
type Action = 'save' | 'probe' | 'list' | 'refresh';
const roles: ModelRole[] = ['review', 'coding', 'decision', 'embedding', 'rerank'];
const protocols = { responses: 'Responses API', claude: 'Claude Messages API', chat: 'Chat Completions API' };
const key = ['model-settings'];

function initial(data: ModelSettings): Draft {
  return { overrides: data.overrides || {}, auto: data.automatic_language, repos: data.repo_languages || {} };
}

function same(a?: ModelChoice, b?: ModelChoice) {
  return a === b || !!a && !!b && a.model === b.model && a.provider === b.provider &&
    a.effort === b.effort && a.protocol === b.protocol;
}

function Status({ message }: { message: Message }) {
  const Icon = message.ok ? CheckCircle2 : CircleAlert;
  return (
    <div className="flex items-start gap-2 text-[13px] leading-5 break-words" role={message.ok ? 'status' : 'alert'}>
      <Icon className={`mt-0.5 w-4 h-4 shrink-0 ${message.ok ? 'text-emerald-600 dark:text-emerald-400' : 'text-rose-600 dark:text-rose-400'}`} />
      {message.text}
    </div>
  );
}

export function ModelSettingsPanel({ repos, active }: { repos: Repo[]; active: boolean }) {
  const { t } = useI18n();
  const query = useQuery({ queryKey: key, queryFn: api.models, enabled: active, retry: false, staleTime: Infinity });
  if (!query.data) return (
    <div className="sw-panel p-6 flex items-center justify-center gap-2 text-sm" role="status">
      {query.isError ? (
        <>
          {t('无法加载模型设置。', 'Could not load model settings.')}
          <button className="sw-btn-ghost px-3 py-2" onClick={() => query.refetch()}>{t('重试', 'Retry')}</button>
        </>
      ) : <><Loader2 className="h-4 w-4 animate-spin" />{t('加载设置中…', 'Loading settings…')}</>}
    </div>
  );
  return <ModelEditor data={query.data} repos={repos} />;
}

function ModelEditor({ data, repos }: { data: ModelSettings; repos: Repo[] }) {
  const qc = useQueryClient();
  const { t, lang } = useI18n();
  const [role, setRole] = useState<ModelRole>('review');
  const [draft, setDraft] = useState(() => initial(data));
  const [busy, setBusy] = useState<Action | null>(null);
  const [notice, setNotice] = useState<Message | null>(null);
  const [report, setReport] = useState<Message | null>(null);
  const [models, setModels] = useState<string[]>([]);
  const info = {
    review: { icon: FileSearch, name: t('代码审查', 'Code review'), note: t('生成 MR 摘要、问题说明和修改建议。', 'Summarizes merge requests, explains findings and suggests fixes.') },
    coding: { icon: Code2, name: t('编码与修复', 'Coding & fixes'), note: t('处理审查修复、CI 自愈、Issue 实现和冲突解决。模型需要支持工具调用。', 'Handles review fixes, CI repairs, issues and conflicts. Requires tool calling.') },
    decision: { icon: ShieldCheck, name: t('发布决策', 'Decisions'), note: t('评估发布风险和 CI 失败类型。留空时由决策服务选择模型。', 'Assesses release risk and CI failures. Leave the ID empty to use the service default.') },
    embedding: { icon: Braces, name: t('向量化', 'Embeddings'), note: t('为代码、故障和历史修复生成检索向量。', 'Converts code, incidents and past fixes into searchable vectors.') },
    rerank: { icon: Layers, name: t('结果重排', 'Reranking'), note: t('按相关度对检索到的代码和历史记录重新排序。', 'Ranks retrieved code and historical context by relevance.') },
  };
  const isLLM = role === 'review' || role === 'coding';
  const defaults = data.defaults || data.active;
  const choiceFor = (r: ModelRole) => draft.overrides[r] || defaults[r];
  const choice = choiceFor(role);
  const providers = (data.providers || []).filter(p => p.roles.includes(role));
  const provider = providers.find(p => p.id === choice.provider);
  const providerName = (p: Provider) => roles.includes(p.id as ModelRole)
    ? info[p.id as ModelRole].name + t('服务', ' service') : p.label;
  const changed = (r: ModelRole) => !same(draft.overrides[r], data.overrides?.[r]);
  const languageChanges = draft.auto !== data.automatic_language ||
    JSON.stringify(draft.repos) !== JSON.stringify(data.repo_languages || {});
  const pending = roles.some(changed) || languageChanges;
  const invalid = (r: ModelRole) => {
    const c = choiceFor(r);
    return (r !== 'decision' && !c.model) || /[\s<>"'`\\]/.test(c.model) || new TextEncoder().encode(c.model).length > 256;
  };
  const unavailable = roles.find(r => draft.overrides[r] && (invalid(r) ||
    !data.providers?.some(p => p.id === choiceFor(r).provider && p.configured)));
  const protocolName = (id: ModelProtocol) => id === 'auto' ? t('自动选择', 'Automatic') : id && protocols[id];
  const serviceDefault = t('服务默认', 'Service default');
  const disabled = busy !== null;
  const canProbe = provider?.configured && !invalid(role);
  const isEmbeddingChange = !same(data.active.embedding, choiceFor('embedding'));
  const fallbackLanguage = draft.auto === 'en' ? 'English' : '简体中文';

  useEffect(() => {
    if (!pending) return;
    function warn(event: BeforeUnloadEvent) { event.preventDefault(); event.returnValue = ''; }
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [pending]);

  function clearMessages() {
    setReport(null);
    setNotice(null);
    setModels([]);
  }

  function edit(patch: Partial<ModelChoice> | null) {
    setNotice(null);
    setReport(null);
    if (!patch || patch.provider || patch.protocol) setModels([]);
    const overrides = { ...draft.overrides };
    const next = { ...choice, ...patch };
    if (next.protocol !== 'auto' && next.protocol !== 'responses') next.effort = '';
    if (!patch || same(next, defaults[role])) delete overrides[role];
    else overrides[role] = next;
    setDraft({ ...draft, overrides });
  }

  function setLanguage(auto: Lang, next = draft.repos) {
    setNotice(null);
    setDraft({ ...draft, auto, repos: next });
  }

  async function handle(action: Action) {
    if (busy) return;
    setBusy(action);
    setNotice(null);
    setReport(null);
    try {
      if (action === 'list') {
        const result = await api.modelList(choice.provider, choice.protocol);
        setModels(result.items);
        if (!result.items.length) setReport({ text: t('列表为空，可以手动输入模型 ID。', 'The list is empty. Enter a model ID manually.') });
      } else if (action === 'probe') {
        const result = await api.probeModel(role, choice);
        const detail = result.detail;
        if (result.ok) {
          setReport({ ok: true, text: [
            t('测试通过', 'Test passed'), detail?.protocol && protocolName(detail.protocol),
            detail?.dimensions && detail.dimensions + t(' 维', ' dimensions'), result.latency_ms != null && `${result.latency_ms} ms`,
          ].filter(Boolean).join(' · ') });
        } else {
          setReport({ text: result.reason === 'timeout' ? t('服务响应超时，请稍后重试。', 'The service timed out. Please retry.')
            : t('测试未通过，请检查服务、模型 ID 和 API 协议。', 'Test failed. Check the service, model ID and API protocol.') });
        }
      } else {
        const next = action === 'refresh' ? await api.models()
          : await api.saveModels(data.revision, draft.overrides, draft.auto, draft.repos);
        qc.setQueryData(key, next);
        setDraft(initial(next));
        setModels([]);
        if (action === 'save') {
          qc.removeQueries({ queryKey: ['system-health'], type: 'inactive' });
          setNotice({ ok: true, text: t('已保存。新任务将使用更新后的配置。', 'Saved. New tasks will use the updated settings.') });
        }
      }
    } catch (e) {
      if (action === 'list') {
        setModels([]);
        setReport({ text: t('未能获取列表，可以手动输入模型 ID。', 'Catalog unavailable. Enter the model ID manually.') });
      } else if (e instanceof ApiError && e.status === 409) {
        setNotice({ conflict: true, text: t('其他管理员刚更新了配置。本次修改尚未保存。', 'Another administrator updated the settings. Your changes were not saved.') });
      } else {
        const message = e instanceof Error ? e.message : t('请求失败，请重试。', 'Request failed. Please retry.');
        (action === 'probe' ? setReport : setNotice)({ text: message });
      }
    } finally {
      setBusy(null);
    }
  }

  function chooseRole(next: ModelRole) {
    setRole(next);
    setReport(null);
    setModels([]);
  }

  const selected = info[role];
  const settingLabel = draft.overrides[role] ? t('自定义', 'Custom') : t('部署默认', 'Deployment default');
  return (
    <div className="grid gap-5" aria-busy={disabled}>
      <section className="sw-panel overflow-hidden" aria-labelledby="models-title">
        <div className="px-4 sm:px-6 py-4 border-b border-[var(--sw-line)] flex flex-wrap items-center justify-between gap-2">
          <h2 id="models-title" className="sw-panel-heading"><SlidersHorizontal />{t('模型配置', 'Model settings')}</h2>
          <div className="sw-hint flex items-center gap-1.5">
            {!data.editable ? <><LockKeyhole size={14} />{t('仅管理员可编辑', 'Only administrators can edit')}</> :
              data.updated_at ? t('上次保存 ', 'Last saved ') + fmtTime(data.updated_at, lang) :
              t('沿用部署时的配置', 'Using deployment settings')}
          </div>
        </div>
        <div className="grid md:grid-cols-[minmax(190px,26%)_minmax(0,1fr)]">
          <div className="p-4 border-b border-[var(--sw-line)] md:hidden">
            <label className="sw-label" htmlFor="model-role">{t('任务类型', 'Task')}</label>
            <select id="model-role" className="sw-field" value={role} disabled={disabled} onChange={e => chooseRole(e.target.value as ModelRole)}>
              {roles.map(r => <option value={r} key={r}>{info[r].name}{changed(r) && ' *'}</option>)}
            </select>
          </div>
          <div className="hidden md:flex flex-col gap-1 p-3 border-r border-[var(--sw-line)]" role="group" aria-label={t('任务类型', 'Task')}>
            {roles.map(r => {
              const Icon = info[r].icon;
              const active = role === r;
              return (
                <button type="button" key={r} aria-pressed={active} disabled={disabled} onClick={() => chooseRole(r)}
                  className={`flex text-left items-center gap-3 p-3 rounded-md transition-colors ${active ? 'bg-[var(--sw-active)]' : 'hover:bg-[var(--sw-bg)]'}`}>
                  <Icon className={`shrink-0 w-[18px] h-[18px] ${active ? 'text-[var(--sw-accent)]' : 'text-[var(--sw-muted)]'}`} />
                  <span className="min-w-0 flex-1">
                    <span className="flex items-center gap-2 text-sm font-medium">{info[r].name}
                      {changed(r) && <span title={t('未保存', 'Unsaved')} className="rounded-full h-1.5 w-1.5 bg-[var(--sw-accent)]" />}
                    </span>
                    <span title={choiceFor(r).model} className="block mt-0.5 truncate text-xs text-[var(--sw-muted)]">{choiceFor(r).model || serviceDefault}</span>
                  </span>
                  {active && <ChevronRight className="w-4 h-4 shrink-0 text-[var(--sw-accent)]" />}
                </button>
              );
            })}
          </div>
          <div className="min-w-0 p-4 sm:p-6 space-y-5">
            <div className="flex items-start justify-between flex-wrap gap-2.5">
              <div className="flex-1 min-w-[180px]">
                <h3 className="font-semibold text-base flex items-center gap-2 flex-wrap">
                  {selected.name}
                  {data.editable && <span className="text-[11px] font-medium px-2 py-0.5 rounded-full border border-[var(--sw-line)] text-[var(--sw-muted)]">{settingLabel}</span>}
                </h3>
                <p className="sw-hint mt-1">{selected.note}</p>
              </div>
              {data.editable && draft.overrides[role] && (
                <button className="sw-btn-ghost px-2.5 py-1.5" disabled={disabled} onClick={() => edit(null)}>
                  <RotateCcw size={13} />{t('恢复默认', 'Restore default')}
                </button>
              )}
            </div>
            {!data.editable ? (
              <dl className="grid gap-4 text-sm">
                {[
                  [t('模型 ID', 'Model ID'), choice.model || serviceDefault],
                  [t('服务', 'Service'), choice.provider],
                  [t('API 协议', 'API protocol'), protocolName(choice.protocol)],
                  [t('推理强度', 'Reasoning effort'), choice.effort],
                ].map(([label, value]) => value && <div key={label} className="grid gap-1 sm:grid-cols-[150px_1fr]"><dt className="sw-hint">{label}</dt><dd className="break-all">{value}</dd></div>)}
              </dl>
            ) : (
              <>
                <fieldset disabled={disabled} className="grid min-w-0 gap-5 lg:grid-cols-2">
                  <div className="min-w-0">
                    <label className="sw-label" htmlFor="model-provider">{t('模型服务', 'Service')}</label>
                    <select className="sw-field" id="model-provider" value={choice.provider} onChange={e => edit({ provider: e.target.value, model: '', effort: '' })}>
                      {providers.map(p => <option key={p.id} value={p.id}>{providerName(p)}{!p.configured && t('（未配置）', ' (not configured)')}</option>)}
                    </select>
                    <p className="sw-hint mt-1.5 break-all">{provider?.configured
                      ? provider.endpoint : t('请先在服务端配置地址和凭据。', 'Configure this service and its credentials on the server first.')}</p>
                  </div>
                  <div className="min-w-0">
                    <label className="sw-label" htmlFor="model-id">{t('模型 ID', 'Model ID')}</label>
                    <div className="flex items-center gap-2">
                      <input id="model-id" className="sw-field" value={choice.model} placeholder={role === 'decision' ? serviceDefault : t('输入模型 ID', 'Enter a model ID')} spellCheck={false}
                        autoComplete="off" aria-invalid={invalid(role)} onChange={e => edit({ model: e.target.value })} />
                      {provider?.catalog && (
                        <button onClick={() => handle('list')} disabled={disabled || !provider.configured} className="sw-btn-ghost h-10 px-3 shrink-0" type="button">
                          {busy === 'list' ? <Loader2 size={15} className="animate-spin" /> : <ArrowDownToLine size={15} />}{t('获取列表', 'Fetch list')}
                        </button>
                      )}
                    </div>
                    {invalid(role) && <p className="mt-1 text-xs text-rose-600 dark:text-rose-400">{t('请填写有效的模型 ID，不含空格。', 'Enter a valid ID without spaces.')}</p>}
                    {!!models.length && <select className="sw-field mt-2" id="model-list" value="" aria-label={t('选择已提供的模型', 'Choose available model')}
                      onChange={e => { edit({ model: e.target.value }); setModels([]); }}>
                      <option value="" disabled>{t('选择可用模型', 'Choose a model')} ({models.length})</option>
                      {models.map(m => <option value={m} key={m}>{m}</option>)}
                    </select>}
                  </div>
                  {isLLM && (
                    <>
                      <div>
                        <label className="sw-label" htmlFor="model-protocol">{t('API 协议', 'API protocol')}</label>
                        <select className="sw-field" id="model-protocol" value={choice.protocol} onChange={e => edit({ protocol: e.target.value as ModelProtocol })}>
                          <option value="auto">{t('自动选择', 'Automatic')}</option>
                          {Object.entries(protocols).map(([id, label]) => <option value={id} key={id}>{label}</option>)}
                        </select>
                        {choice.protocol === 'auto' && <p className="sw-hint mt-1.5">Responses → Claude Messages → Chat Completions</p>}
                      </div>
                      {(choice.protocol === 'responses' || choice.protocol === 'auto') && (
                        <div>
                          <label className="sw-label" htmlFor="model-effort">{t('推理强度', 'Reasoning effort')}</label>
                          <select className="sw-field" id="model-effort" value={choice.effort} onChange={e => edit({ effort: e.target.value })}>
                            <option value="">{serviceDefault}</option>
                            {['none', 'minimal', 'low', 'medium', 'high', 'xhigh'].map(e => <option key={e}>{e}</option>)}
                          </select>
                          <p className="sw-hint mt-1.5">{t('仅在使用 Responses API 时发送。', 'Sent only with the Responses API.')}</p>
                        </div>
                      )}
                    </>
                  )}
                </fieldset>
                <div className="border-t border-[var(--sw-line)] pt-4 space-y-2">
                  <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
                    <button className="sw-btn-ghost h-10 px-4" disabled={disabled || !canProbe} onClick={() => handle('probe')}>
                      {busy === 'probe' ? <Loader2 size={15} className="animate-spin" /> : <Plug size={15} />}
                      {busy === 'probe' ? t('测试中…', 'Testing…') : t('测试连接', 'Test connection')}
                    </button>
                    <p className="sw-hint">{t('用示例内容发起一次真实请求，可能产生费用。不会发送仓库代码。', 'Sends a sample request without repository code. Usage charges may apply.')}</p>
                  </div>
                  {report && <Status message={report} />}
                </div>
              </>
            )}
          </div>
        </div>
      </section>

      <section className="sw-panel p-4 sm:px-6 sm:py-5" aria-labelledby="output-title">
        <div className="flex flex-wrap justify-between items-start gap-4">
          <div className="flex-1 min-w-[205px]">
            <h2 className="sw-panel-heading" id="output-title"><Languages />{t('输出语言', 'Output language')}</h2>
            <p className="sw-hint mt-2">
              {t('手动任务跟随当前界面语言。GitLab 自动触发的审查、修复说明和 MR 评论使用仓库的语言。', 'Manual tasks use your portal language. GitLab-triggered reviews, fix descriptions and MR comments use the repository language.')}
            </p>
          </div>
          <div className="w-full sm:w-[230px]">
            <label className="sw-label" htmlFor="automatic-language">{t('仓库默认语言', 'Repository default')}</label>
            <select className="sw-field" id="automatic-language" value={draft.auto} disabled={!data.editable || disabled}
              onChange={e => setLanguage(e.target.value as Lang)}>
              <option value="en">English</option><option value="zh">简体中文</option>
            </select>
          </div>
        </div>
        {data.editable && repos.length > 0 && (
          <details className="mt-4 border-t border-[var(--sw-line)] pt-4">
            <summary className="cursor-pointer text-sm font-medium">{t('按仓库设置', 'Per-repository settings')} ({repos.length})</summary>
            <div className="grid gap-y-3 mt-4">
              {repos.map(({ gitlab_project_id: id, path_with_namespace: path }) => (
                <div key={id} className="flex flex-wrap items-center gap-2 sm:gap-4">
                  <label className="text-sm flex-1 min-w-[160px] break-all" htmlFor={`repo-lang-${id}`}>{path}</label>
                  <select className="sw-field sm:w-[230px]" id={`repo-lang-${id}`} disabled={disabled} value={draft.repos[id] || 'default'}
                    onChange={e => {
                      const next = { ...draft.repos };
                      if (e.target.value === 'default') delete next[id]; else next[id] = e.target.value as Lang;
                      setLanguage(draft.auto, next);
                    }}>
                    <option value="default">{t('跟随默认', 'Use default')} · {fallbackLanguage}</option>
                    <option value="en">English</option><option value="zh">简体中文</option>
                  </select>
                </div>
              ))}
            </div>
          </details>
        )}
      </section>
      {data.editable && (
        <div className={`sw-panel px-4 sm:px-6 py-3.5 space-y-3 ${pending ? 'sticky z-10 bottom-2 shadow-lg' : ''}`}>
          {isEmbeddingChange && <Status message={{ text: t('更换向量模型后需要为仓库重新建立索引。已有向量将保留在原索引中。', 'Reindex your repositories after changing embeddings. Previous vectors stay in their original index.') }} />}
          <div className="flex items-center flex-wrap justify-between gap-3">
            <div className="min-w-[150px] flex-1">
              {notice ? <Status message={notice} /> : unavailable ?
                <Status message={{ text: info[unavailable].name + t('的服务或模型 ID 尚未就绪。', ' needs a valid service and model ID.') }} /> :
                <p className="sw-hint">{pending ? t('有未保存的更改。运行中的任务不受影响。', 'Unsaved changes. Running tasks keep their settings.')
                  : t('保存后对新任务生效。凭据由服务端管理。', 'Saved settings apply to new tasks. Credentials stay on the server.')}</p>}
            </div>
            <div className="flex flex-wrap gap-2 ml-auto">
              {notice?.conflict ? (
                <button className="sw-btn-ghost px-3 h-10" disabled={disabled} onClick={() => handle('refresh')}>{t('放弃修改并重新加载', 'Discard and reload')}</button>
              ) : pending ? (
                <button className="sw-btn-ghost px-3 h-10" disabled={disabled} onClick={() => { setDraft(initial(data)); clearMessages(); }}>{t('撤销修改', 'Discard')}</button>
              ) : (
                <button className="sw-btn-ghost px-3 h-10" aria-label={t('刷新设置', 'Refresh settings')} disabled={disabled} onClick={() => handle('refresh')}>
                  <RotateCcw size={15} className={busy === 'refresh' ? 'animate-spin' : ''} />
                </button>
              )}
              <button className="sw-btn-signal px-4 h-10" disabled={disabled || !pending || !!unavailable || notice?.conflict} onClick={() => handle('save')}>
                {busy === 'save' ? <Loader2 size={15} className="animate-spin" /> : <Save size={15} />}
                {busy === 'save' ? t('保存中…', 'Saving…') : t('保存更改', 'Save changes')}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
