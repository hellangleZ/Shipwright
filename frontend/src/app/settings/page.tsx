'use client';

import React, { useEffect, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Bell,
  Box,
  GitBranch,
  History,
  KeyRound,
  Loader2,
  Play,
  Plus,
  Save,
  SlidersHorizontal,
  Server,
  Shield,
  Trash2,
  Users,
} from 'lucide-react';
import { AppShell, SystemStatus } from '@/components/shell';
import { Automation } from '@/components/automation';
import { ModelSettingsPanel } from '@/components/model-settings';
import { api, fmtTime, statusLabel, statusPill } from '@/lib/api';
import { useI18n } from '@/lib/i18n';

export default function SettingsPage() {
  const qc = useQueryClient();
  const { lang, t } = useI18n();
  const [tab, setTab] = useState('models');
  useEffect(() => {
    const onHash = () => {
      const view = window.location.hash.slice(1);
      setTab(['models', 'automation', 'integrations', 'rbac', 'git', 'sandbox', 'audit'].includes(view) ? view : 'models');
      setMsg(null);
    };
    onHash();
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);
  const [busy, setBusy] = useState<string | null>(null);
  const [msg, setMsg] = useState<{ type: 'ok' | 'err'; text: string } | null>(null);

  // Integrations state
  const [oauth, setOauth] = useState<any>({ enabled: true, client_id: '', client_secret: '', redirect_uri: '', scopes: 'read_user', default_role: 'developer' });
  const [ldap, setLdap] = useState<any>({ enabled: false, host: '', port: 389, bind_dn_template: 'uid={username},ou=users,dc=company,dc=com', base_dn: 'dc=company,dc=com', default_role: 'developer', timeout_secs: 6 });
  const [feishu, setFeishu] = useState<any>({ enabled: false, webhook_url: '', signing_secret: '', notify_approval: true, notify_review: true, notify_heal: true, notify_rollback: true, notify_slo: true });

  // RBAC forms
  const [newUser, setNewUser] = useState({ email: '', name: '', role: 'developer', password: '' });
  const [newBind, setNewBind] = useState({ user_email: '', gitlab_project_id: 0, role: 'maintainer', can_review: true, can_merge: true, can_deploy_staging: true, can_deploy_prod: false, can_rollback: true, can_manage_policy: false });

  // Multi-Git provider form
  const [newProvider, setNewProvider] = useState({ kind: 'github', name: '', api_url: 'https://api.github.com', public_url: '', token: '', webhook_secret: '', default_owner: '' });
  const [providerRepos, setProviderRepos] = useState<Record<string, any[]>>({});

  // Ephemeral k8s Job form
  const [jobPid, setJobPid] = useState<number>(0);
  const [jobRef, setJobRef] = useState('');
  const [jobImage, setJobImage] = useState('');
  const [jobCmd, setJobCmd] = useState('');

  const { data: reposData } = useQuery({ queryKey: ['repos'], enabled: ['models','automation','rbac','sandbox'].includes(tab), queryFn: () => api.repos() });
  const repos = reposData?.items || [];
  useEffect(() => {
    if (!jobPid && repos.length > 0) {
      setJobPid(repos[0].gitlab_project_id);
      setJobRef(repos[0].default_branch || 'main');
    }
  }, [repos, jobPid]);

  const { data: audits } = useQuery({ queryKey: ['audits'], enabled: tab === 'audit', queryFn: () => api.auditLogs() });
  const { data: oauthData, isError: oauthError } = useQuery({ queryKey: ['v3-oauth'], enabled: tab === 'integrations', queryFn: () => api.getGitLabOAuth(), retry: false });
  const { data: ldapData, isError: ldapError } = useQuery({ queryKey: ['v3-ldap'], enabled: tab === 'integrations', queryFn: () => api.getLdap(), retry: false });
  const { data: feishuData, isError: feishuError } = useQuery({ queryKey: ['v3-feishu'], enabled: tab === 'integrations', queryFn: () => api.getFeishu(), retry: false });
  const { data: v3UsersData, refetch: refetchUsers } = useQuery({ queryKey: ['v3-users'], enabled: tab === 'rbac', queryFn: () => api.v3Users() });
  const { data: rbacData, refetch: refetchRbac } = useQuery({ queryKey: ['v3-rbac'], enabled: tab === 'rbac', queryFn: () => api.v3RbacBindings() });
  const { data: gitProvData, refetch: refetchProviders } = useQuery({ queryKey: ['v3-git-providers'], enabled: tab === 'git', queryFn: () => api.gitProviders() });
  const { data: sbxJobsData, refetch: refetchSbxJobs } = useQuery({ queryKey: ['v3-sbx-jobs'], enabled: tab === 'sandbox', queryFn: () => api.sandboxJobs() });

  useEffect(() => { if (oauthData) setOauth((prev: any) => ({ ...prev, ...oauthData, client_secret: '' })); }, [oauthData]);
  useEffect(() => { if (ldapData) setLdap(ldapData); }, [ldapData]);
  useEffect(() => { if (feishuData) setFeishu((prev: any) => ({ ...prev, ...feishuData, signing_secret: '' })); }, [feishuData]);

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
        <h1 className="text-2xl font-semibold tracking-tight">{t('系统设置', 'Settings')}</h1>

        {msg && (
          <div className={`sticky top-16 z-20 rounded-lg shadow-md bg-[var(--sw-surface)] border px-4 py-2.5 text-sm flex justify-between items-center ${msg.type === 'ok' ? 'border-emerald-500/40 text-emerald-700 dark:text-emerald-400' : 'border-rose-500/40 text-rose-700 dark:text-rose-400'}`}>
            <span className="min-w-0 break-words" role={msg.type === 'err' ? 'alert' : 'status'}>{msg.text}</span>
            <button aria-label={t('关闭提示', 'Dismiss')} onClick={() => setMsg(null)}>[✕]</button>
          </div>
        )}

        <nav className="sw-settings-nav" aria-label={t('设置分类', 'Settings sections')}>
          {[
            { id: 'automation', label: t('仓库与提示词','Automation'), icon: SlidersHorizontal },
            { id: 'models', label: t('模型与语言', 'Models & language'), icon: SlidersHorizontal },
            { id: 'integrations', label: t('登录与通知', 'Sign-in & alerts'), icon: KeyRound },
            { id: 'rbac', label: t('成员与权限', 'Permissions'), icon: Shield },
            { id: 'git', label: t('代码源', 'Git providers'), icon: GitBranch },
            { id: 'sandbox', label: t('沙箱任务', 'Sandbox'), icon: Box },
            { id: 'audit', label: t('审计与状态', 'Audit & health'), icon: Server },
          ].map(({ id, label, icon: Icon }) => (
            <a key={id} href={'#'+id} aria-current={tab === id ? 'page' : undefined}>
              <Icon className="h-4 w-4 shrink-0 hidden lg:block" />{label}
            </a>
          ))}
        </nav>

        <div hidden={tab!=='automation'}><Automation active={tab==='automation'} repos={repos}/></div>
        <div hidden={tab !== 'models'}>
          <ModelSettingsPanel active={tab === 'models'} repos={repos} />
        </div>

        {/* TAB 1: GitLab OAuth 2.0 + LDAP v3 + Feishu */}
        {tab === 'integrations' && (oauthError || ldapError || feishuError) &&
          <div className="sw-panel p-5 text-sm" role="alert">
            {t('无法加载全部集成设置，请确认管理权限或稍后重试。', 'Some integrations are unavailable. Check your permissions or retry later.')}
          </div>}
        {tab === 'integrations' && (
          <div className="grid grid-cols-1 xl:grid-cols-3 gap-5">
            {/* GitLab OAuth 2.0 */}
            <form
              onSubmit={(e) => {
                e.preventDefault();
                run('save-oauth', async () => {
                  await api.saveGitLabOAuth(oauth);
                  setOauth((prev: any) => ({ ...prev, client_secret: '' }));
                  qc.invalidateQueries({ queryKey: ['v3-oauth'] });
                  return t('GitLab OAuth 2.0 配置已保存并生效', 'GitLab OAuth 2.0 configuration saved');
                });
              }}
              className="sw-panel flex flex-col justify-between"
            >
              <fieldset className="flex flex-col justify-between min-w-0 h-full" disabled={!oauthData || !!busy}>
              <div>
                <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center justify-between">
                  <span className="text-[13px] font-semibold text-[var(--sw-ink)]">01 // GITLAB OAUTH 2.0 SSO</span>
                  <label className="inline-flex items-center gap-1.5 text-xs">
                    <input type="checkbox" className="accent-[#ff4d00]" checked={!!oauth.enabled} onChange={(e) => setOauth({ ...oauth, enabled: e.target.checked })} />
                    {oauth.enabled ? 'ENABLED' : 'OFF'}
                  </label>
                </div>
                <div className="p-4 space-y-3 font-mono text-xs">
                  <div>
                    <label className="block sw-kicker mb-1">CLIENT ID</label>
                    <input value={oauth.client_id || ''} onChange={(e) => setOauth({ ...oauth, client_id: e.target.value })} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]" />
                  </div>
                  <div>
                    <label className="block sw-kicker mb-1">CLIENT SECRET {oauth.has_client_secret ? '(STORED — LEAVE BLANK TO KEEP)' : ''}</label>
                    <input type="password" value={oauth.client_secret || ''} onChange={(e) => setOauth({ ...oauth, client_secret: e.target.value })} placeholder="••••••••" className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]" />
                  </div>
                  <div>
                    <label className="block sw-kicker mb-1">CALLBACK REDIRECT URI</label>
                    <input value={oauth.redirect_uri || ''} onChange={(e) => setOauth({ ...oauth, redirect_uri: e.target.value })} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]" />
                  </div>
                  <div>
                    <label className="block sw-kicker mb-1">{t('首次登录默认角色', 'DEFAULT NEW USER ROLE')}</label>
                    <select value={oauth.default_role || 'developer'} onChange={(e) => setOauth({ ...oauth, default_role: e.target.value })} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]">
                      <option value="developer">developer</option>
                      <option value="maintainer">maintainer</option>
                      <option value="release_manager">release_manager</option>
                      <option value="viewer">viewer</option>
                    </select>
                  </div>
                </div>
              </div>
              <div className="p-4 pt-0">
                <button type="submit" disabled={!!busy} className="w-full sw-btn-signal py-2">
                  <Save className="h-3.5 w-3.5" /> {t('保存 OAuth 配置', 'SAVE OAUTH CONFIG')}
                </button>
              </div>
              </fieldset>
            </form>

            {/* LDAP v3 Directory */}
            <form
              onSubmit={(e) => {
                e.preventDefault();
                run('save-ldap', async () => {
                  await api.saveLdap({ ...ldap, port: Number(ldap.port) || 389 });
                  qc.invalidateQueries({ queryKey: ['v3-ldap'] });
                  return t('LDAP v3 认证配置已保存', 'LDAP v3 configuration saved');
                });
              }}
              className="sw-panel flex flex-col justify-between"
            >
              <fieldset className="flex flex-col justify-between min-w-0 h-full" disabled={!ldapData || !!busy}>
              <div>
                <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center justify-between">
                  <span className="text-[13px] font-semibold text-[var(--sw-ink)]">02 // LDAP V3 (RFC 4511)</span>
                  <label className="inline-flex items-center gap-1.5 text-xs">
                    <input type="checkbox" className="accent-[#ff4d00]" checked={!!ldap.enabled} onChange={(e) => setLdap({ ...ldap, enabled: e.target.checked })} />
                    {ldap.enabled ? 'ENABLED' : 'OFF'}
                  </label>
                </div>
                <div className="p-4 space-y-3 font-mono text-xs">
                  <div className="grid grid-cols-3 gap-2">
                    <div className="col-span-2">
                      <label className="block sw-kicker mb-1">LDAP HOST</label>
                      <input value={ldap.host || ''} onChange={(e) => setLdap({ ...ldap, host: e.target.value })} placeholder="ldap.corp.local" className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]" />
                    </div>
                    <div>
                      <label className="block sw-kicker mb-1">PORT</label>
                      <input type="number" value={ldap.port || 389} onChange={(e) => setLdap({ ...ldap, port: Number(e.target.value) })} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]" />
                    </div>
                  </div>
                  <div>
                    <label className="block sw-kicker mb-1">BIND DN TEMPLATE</label>
                    <input value={ldap.bind_dn_template || ''} onChange={(e) => setLdap({ ...ldap, bind_dn_template: e.target.value })} placeholder="uid={username},ou=users,dc=corp,dc=com" className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]" />
                  </div>
                  <div>
                    <label className="block sw-kicker mb-1">{t('默认映射角色', 'DEFAULT MAPPED ROLE')}</label>
                    <select value={ldap.default_role || 'developer'} onChange={(e) => setLdap({ ...ldap, default_role: e.target.value })} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]">
                      <option value="developer">developer</option>
                      <option value="maintainer">maintainer</option>
                      <option value="release_manager">release_manager</option>
                      <option value="viewer">viewer</option>
                    </select>
                  </div>
                </div>
              </div>
              <div className="p-4 pt-0 grid grid-cols-2 gap-2">
                <button
                  type="button"
                  disabled={!!busy || !ldap.host?.trim()}
                  onClick={() =>
                    run('test-ldap', async () => {
                      const r = await api.testLdap({ ...ldap, port: Number(ldap.port) || 389 });
                      if (!r.ok) throw new Error(t('LDAP 连接失败。', 'LDAP connection failed.'));
                      return `LDAP TCP OK: ${r.address} (${r.latency_ms}ms · ${r.protocol})`;
                    })
                  }
                  className="sw-btn-ghost py-2"
                >
                  {t('测试连通', 'TEST TCP')}
                </button>
                <button type="submit" disabled={!!busy} className="sw-btn-signal py-2">
                  <Save className="h-3.5 w-3.5" /> {t('保存 LDAP', 'SAVE LDAP')}
                </button>
              </div>
              </fieldset>
            </form>

            {/* Feishu Webhook + HMAC-SHA256 */}
            <form
              onSubmit={(e) => {
                e.preventDefault();
                run('save-feishu', async () => {
                  await api.saveFeishu(feishu);
                  setFeishu((prev: any) => ({ ...prev, signing_secret: '' }));
                  qc.invalidateQueries({ queryKey: ['v3-feishu'] });
                  return t('飞书机器人告警配置已保存', 'Feishu webhook configuration saved');
                });
              }}
              className="sw-panel flex flex-col justify-between"
            >
              <fieldset className="flex flex-col justify-between min-w-0 h-full" disabled={!feishuData || !!busy}>
              <div>
                <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center justify-between">
                  <span className="text-[13px] font-semibold text-[var(--sw-ink)] flex items-center gap-1.5">
                    <Bell className="h-3 w-3 text-[#ff4d00]" /> 03 // {t('飞书 (FEISHU) 卡片推送', 'FEISHU WEBHOOK')}
                  </span>
                  <label className="inline-flex items-center gap-1.5 text-xs">
                    <input type="checkbox" className="accent-[#ff4d00]" checked={!!feishu.enabled} onChange={(e) => setFeishu({ ...feishu, enabled: e.target.checked })} />
                    {feishu.enabled ? 'ENABLED' : 'OFF'}
                  </label>
                </div>
                <div className="p-4 space-y-3 font-mono text-xs">
                  <div>
                    <label className="block sw-kicker mb-1">WEBHOOK URL</label>
                    <input value={feishu.webhook_url || ''} onChange={(e) => setFeishu({ ...feishu, webhook_url: e.target.value })} placeholder="https://open.feishu.cn/open-apis/bot/v2/hook/..." className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]" />
                  </div>
                  <div>
                    <label className="block sw-kicker mb-1">SIGNING SECRET (HMAC-SHA256) {feishu.has_signing_secret ? '(STORED)' : ''}</label>
                    <input type="password" value={feishu.signing_secret || ''} onChange={(e) => setFeishu({ ...feishu, signing_secret: e.target.value })} placeholder={t('可选：飞书签名密钥', 'Optional signing secret')} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-xs text-[var(--sw-ink)]" />
                  </div>
                  <div className="grid grid-cols-2 gap-1.5 pt-1">
                    {[
                      { k: 'notify_review', l: t('代码审查', 'Reviews') },
                      { k: 'notify_approval', l: t('门禁审批', 'Approvals') },
                      { k: 'notify_rollback', l: t('手动回滚', 'Manual rollbacks') },
                      { k: 'notify_slo', l: t('SLO 超限与恢复', 'SLO breach & recovery') },
                      { k: 'notify_heal', l: t('CI 自愈', 'CI Heals') },
                    ].map((ev) => (
                      <label key={ev.k} className="flex items-center gap-1.5 text-[11px] font-sans text-[var(--sw-ink)]">
                        <input type="checkbox" className="accent-[#ff4d00]" checked={!!feishu[ev.k]} onChange={(e) => setFeishu({ ...feishu, [ev.k]: e.target.checked })} />
                        {ev.l}
                      </label>
                    ))}
                  </div>
                </div>
              </div>
              <div className="p-4 pt-0 grid grid-cols-2 gap-2">
                <button
                  type="button"
                  disabled={!!busy || !feishu.webhook_url?.trim()}
                  onClick={() =>
                    window.confirm(t('将向配置的飞书群发送测试卡片，确认发送？', 'Send a test card to the configured Feishu group?')) && run('test-feishu', async () => {
                      const result = await api.testFeishu(feishu);
                      if (!result.ok) throw new Error(t('测试卡片发送失败。', 'The test card could not be sent.'));
                      return t('已向飞书群发送测试交互卡片', 'Sent test interactive card to Feishu');
                    })
                  }
                  className="sw-btn-ghost py-2"
                >
                  {t('发送测试卡片', 'SEND TEST')}
                </button>
                <button type="submit" disabled={!!busy} className="sw-btn-signal py-2">
                  <Save className="h-3.5 w-3.5" /> {t('保存飞书', 'SAVE FEISHU')}
                </button>
              </div>
              </fieldset>
            </form>
          </div>
        )}

        {/* TAB 2: PER-REPO RBAC */}
        {tab === 'rbac' && (
          <div className="grid grid-cols-1 xl:grid-cols-12 gap-5">
            {/* Users Management */}
            <div className="xl:col-span-5 sw-panel">
              <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center gap-2 text-[13px] font-semibold text-[var(--sw-ink)]">
                <Users className="h-3.5 w-3.5 text-[#ff4d00]" />
                <span>{t('用户目录（本地 / OAuth / LDAP）', 'OPERATOR DIRECTORY')}</span>
              </div>
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  run('add-user', async () => {
                    await api.v3UpsertUser(newUser);
                    setNewUser({ email: '', name: '', role: 'developer', password: '' });
                    refetchUsers();
                    return t('用户已创建/更新', 'Operator upserted');
                  });
                }}
                className="p-4 border-b border-[var(--sw-line)] grid grid-cols-2 gap-2 font-mono text-xs"
              >
                <input required value={newUser.email} onChange={(e) => setNewUser({ ...newUser, email: e.target.value })} placeholder="email / username" className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]" />
                <input value={newUser.name} onChange={(e) => setNewUser({ ...newUser, name: e.target.value })} placeholder={t('显示姓名', 'Display name')} className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]" />
                <select value={newUser.role} onChange={(e) => setNewUser({ ...newUser, role: e.target.value })} className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]">
                  <option value="viewer">viewer</option>
                  <option value="developer">developer</option>
                  <option value="maintainer">maintainer</option>
                  <option value="release_manager">release_manager</option>
                  <option value="admin">admin</option>
                </select>
                <input type="password" value={newUser.password} onChange={(e) => setNewUser({ ...newUser, password: e.target.value })} placeholder={t('初始密码 (可选)', 'Password (optional)')} className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]" />
                <button type="submit" disabled={!!busy} className="col-span-2 sw-btn-ink py-1.5">
                  <Plus className="h-3.5 w-3.5" /> {t('添加 / 更新操作员', 'UPSERT OPERATOR')}
                </button>
              </form>
              <div className="divide-y divide-[var(--sw-line)] max-h-80 overflow-y-auto font-mono text-xs">
                {(v3UsersData?.items || []).map((u: any) => (
                  <div key={u.id + u.email} className="px-4 py-2.5 flex flex-wrap items-center justify-between gap-2">
                    <div className="min-w-0 flex-1 basis-48 [overflow-wrap:anywhere]">
                      <div className="text-[var(--sw-ink)] font-semibold">{u.email} {u.name && <span className="font-normal text-[var(--sw-muted)]">({u.name})</span>}</div>
                      <div className="text-[10px] text-[var(--sw-muted)]">SRC={u.auth_source}</div>
                    </div>
                    <span className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2 py-0.5 text-[10px] uppercase text-[#ff4d00]">
                      {u.role}
                    </span>
                  </div>
                ))}
              </div>
            </div>

            {/* Per-Repo RBAC Bindings Matrix */}
            <div className="xl:col-span-7 sw-panel">
              <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center gap-2 text-[13px] font-semibold text-[var(--sw-ink)]">
                <Shield className="h-3.5 w-3.5 text-[#ff4d00]" />
                <span>{t('按仓库细粒度 RBAC 授权矩阵（强制校验 Merge / Staging / Prod / Rollback）', 'PER-REPOSITORY RBAC MATRIX')}</span>
              </div>
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  run('add-rbac', async () => {
                    await api.v3UpsertRbac(newBind);
                    refetchRbac();
                    return t('仓库级 RBAC 规则已保存并实时生效', 'Per-repository RBAC rule saved');
                  });
                }}
                className="p-4 border-b border-[var(--sw-line)] space-y-3 font-mono text-xs"
              >
                <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
                  <input required value={newBind.user_email} onChange={(e) => setNewBind({ ...newBind, user_email: e.target.value })} placeholder="user email / uid" className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]" />
                  <select value={newBind.gitlab_project_id} onChange={(e) => setNewBind({ ...newBind, gitlab_project_id: Number(e.target.value) })} className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]">
                    <option value={0}>{t('全局所有仓库 (GLOBAL *)', 'ALL REPOS (GLOBAL *)')}</option>
                    {repos.map((r: any) => (
                      <option key={r.gitlab_project_id} value={r.gitlab_project_id}>#{r.gitlab_project_id} {r.path_with_namespace}</option>
                    ))}
                  </select>
                  <select
                    value={newBind.role}
                    onChange={(e) => {
                      const r = e.target.value;
                      const preset: Record<string, any> = {
                        admin: { can_review: true, can_merge: true, can_deploy_staging: true, can_deploy_prod: true, can_rollback: true, can_manage_policy: true },
                        release_manager: { can_review: true, can_merge: true, can_deploy_staging: true, can_deploy_prod: true, can_rollback: true, can_manage_policy: false },
                        maintainer: { can_review: true, can_merge: true, can_deploy_staging: true, can_deploy_prod: false, can_rollback: true, can_manage_policy: false },
                        developer: { can_review: true, can_merge: false, can_deploy_staging: true, can_deploy_prod: false, can_rollback: false, can_manage_policy: false },
                        viewer: { can_review: false, can_merge: false, can_deploy_staging: false, can_deploy_prod: false, can_rollback: false, can_manage_policy: false },
                      };
                      setNewBind({ ...newBind, role: r, ...(preset[r] || {}) });
                    }}
                    className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-1.5 text-[var(--sw-ink)]"
                  >
                    <option value="viewer">viewer</option>
                    <option value="developer">developer</option>
                    <option value="maintainer">maintainer</option>
                    <option value="release_manager">release_manager</option>
                    <option value="admin">admin</option>
                  </select>
                </div>
                <div className="flex flex-wrap gap-3 text-[11px]">
                  {[
                    { k: 'can_review', l: 'REVIEW' },
                    { k: 'can_merge', l: 'MERGE MR' },
                    { k: 'can_deploy_staging', l: 'STAGING' },
                    { k: 'can_deploy_prod', l: 'PROD APPROVE' },
                    { k: 'can_rollback', l: 'ROLLBACK' },
                    { k: 'can_manage_policy', l: 'POLICY/ADMIN' },
                  ].map((p) => (
                    <label key={p.k} className="inline-flex items-center gap-1 text-[var(--sw-ink)]">
                      <input type="checkbox" className="accent-[#ff4d00]" checked={Boolean((newBind as any)[p.k])} onChange={(e) => setNewBind({ ...newBind, [p.k]: e.target.checked })} />
                      {p.l}
                    </label>
                  ))}
                </div>
                <button type="submit" disabled={!!busy} className="sw-btn-signal px-4 py-1.5">
                  <Save className="h-3.5 w-3.5" /> {t('授予 / 更新仓库权限', 'SAVE RBAC BINDING')}
                </button>
              </form>

              <div className="divide-y divide-[var(--sw-line)] text-[13px]">
                {(rbacData?.items || []).map((b: any) => (
                  <div key={b.id} className="px-4 py-2.5 flex flex-wrap items-center justify-between gap-2">
                    <div className="min-w-0 space-y-0.5 [overflow-wrap:anywhere]">
                      <div className="text-[var(--sw-ink)] font-semibold">
                        {b.user_email} <span className="text-[#ff4d00]">@ {b.gitlab_project_id === 0 ? 'GLOBAL *' : `REPO #${b.gitlab_project_id}`}</span> · {b.role.toUpperCase()}
                      </div>
                      <div className="text-[10px] text-[var(--sw-muted)] flex flex-wrap gap-2">
                        {b.can_review && <span>✓REVIEW</span>}
                        {b.can_merge && <span>✓MERGE</span>}
                        {b.can_deploy_staging && <span>✓STAGING</span>}
                        {b.can_deploy_prod && <span className="text-emerald-500">✓PROD</span>}
                        {b.can_rollback && <span className="text-amber-400">✓ROLLBACK</span>}
                        {b.can_manage_policy && <span className="text-[#ff4d00]">✓ADMIN</span>}
                      </div>
                    </div>
                    <button
                      aria-label={t('删除权限绑定', 'Remove binding')} disabled={!!busy}
                          onClick={() => window.confirm(t(`确认删除 ${b.user_email} 的权限绑定？`, `Remove the permission binding for ${b.user_email}?`)) && run(`del-rbac-${b.id}`, async () => { await api.v3DeleteRbac(b.id); refetchRbac(); return 'RBAC binding deleted'; })}
                      className="sw-btn-ghost p-1.5 hover:!border-rose-500 hover:!text-rose-400"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
                {(rbacData?.items || []).length === 0 && (
                  <div className="p-6 text-center text-[var(--sw-muted)]">{t('暂无自定义仓库级 RBAC 绑定（默认使用账号角色矩阵）', 'No custom repo bindings (using default role matrix)')}</div>
                )}
              </div>
            </div>
          </div>
        )}

        {/* TAB 3: MULTI-PROVIDER GIT (GITLAB / GITHUB) */}
        {tab === 'git' && (
          <div className="grid grid-cols-1 xl:grid-cols-12 gap-5">
            <form
              onSubmit={(e) => {
                e.preventDefault();
                run('add-gitp', async () => {
                  await api.saveGitProvider({ ...newProvider, public_url: newProvider.api_url === 'https://api.github.com' ? 'https://github.com' : newProvider.api_url });
                  setNewProvider({ kind: 'github', name: '', api_url: 'https://api.github.com', public_url: '', token: '', webhook_secret: '', default_owner: '' });
                  refetchProviders();
                  return t('Git 代码源已接入保存', 'Git provider saved');
                });
              }}
              className="xl:col-span-5 sw-panel p-4 space-y-3 font-mono text-xs self-start"
            >
              <div className="sw-kicker">{t('接入新代码托管源（GITLAB / GITHUB）', 'ADD GIT PROVIDER (GITLAB / GITHUB)')}</div>
              <div className="grid grid-cols-2 gap-2">
                <select
                  value={newProvider.kind}
                  onChange={(e) => {
                    const k = e.target.value;
                    setNewProvider({
                      ...newProvider,
                      kind: k,
                      api_url: k === 'github' ? 'https://api.github.com' : '',
                      public_url: '', token: '', webhook_secret: '',
                    });
                  }}
                  className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-[var(--sw-ink)]"
                >
                  <option value="github">GitHub</option>
                  <option value="gitlab">GitLab</option>
                </select>
                <input required value={newProvider.name} onChange={(e) => setNewProvider({ ...newProvider, name: e.target.value })} placeholder={t('连接名称', 'Connection name')} className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-[var(--sw-ink)]" />
              </div>
              <input required type="url" value={newProvider.api_url} onChange={(e) => setNewProvider({ ...newProvider, api_url: e.target.value })} placeholder="API Base URL" className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-[var(--sw-ink)]" />
              <input type="password" value={newProvider.token} onChange={(e) => setNewProvider({ ...newProvider, token: e.target.value })} placeholder="Personal Access Token" className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-[var(--sw-ink)]" />
              <input type="password" value={newProvider.webhook_secret} onChange={(e) => setNewProvider({ ...newProvider, webhook_secret: e.target.value })} required={newProvider.kind==="github"} placeholder="Webhook HMAC Secret" className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-[var(--sw-ink)]" />
              <button type="submit" disabled={!!busy} className="w-full sw-btn-signal py-2">
                <Plus className="h-3.5 w-3.5" /> {t('添加代码源连接', 'REGISTER GIT PROVIDER')}
              </button>
              <div className="pt-2 border-t border-[var(--sw-line)] text-[10px] text-[var(--sw-muted)] space-y-1">
                <div>INBOUND WEBHOOK ENDPOINTS:</div>
                <div>• POST /webhooks/gitlab</div>
                <div>• POST /webhooks/github?provider=ID (HMAC-SHA256)</div>
              </div>
            </form>

            <div className="xl:col-span-7 sw-panel">
              <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] text-[13px] font-semibold text-[var(--sw-ink)]">
                {t('已配置的多源 Git 适配器', 'CONFIGURED GIT PROVIDERS')}
              </div>
              <div className="divide-y divide-[var(--sw-line)]">
                {(gitProvData?.items || []).map((p: any) => (
                  <div key={p.id} className="p-4 space-y-2.5 font-mono text-xs">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="min-w-0 [overflow-wrap:anywhere]">
                        <span className="border border-[#ff4d00]/50 text-[#ff4d00] px-1.5 py-0.5 text-[10px] uppercase mr-2">{p.kind}</span>
                        <span className="font-semibold text-[var(--sw-ink)]">{p.name}</span>
                        <div className="text-[10px] text-[var(--sw-muted)] mt-0.5">{p.api_url}</div>
                      </div>
                      <div className="flex items-center gap-1.5">
                        <button
                          disabled={!!busy}
                          onClick={() => run(`tp-${p.id}`, async () => { const r = await api.testGitProvider(p.id);
                            if (r.ok !== true) throw new Error(t('代码源连接失败，请检查地址和凭据。', 'Connection failed. Check the service URL and credentials.'));
                            return t(`${p.name} 连接正常。`, `Connected to ${p.name}.`); })}
                          className="sw-btn-ghost px-2.5 py-1 text-[10px]"
                        >
                          {t('探测', 'TEST')}
                        </button>
                        <button
                          disabled={!!busy}
                          onClick={() => run(`rp-${p.id}`, async () => { const r = await api.gitProviderRepos(p.id); setProviderRepos((prev) => ({ ...prev, [p.id]: r.items || [] })); return `Loaded ${(r.items || []).length} repos from ${p.name}`; })}
                          className="sw-btn-ink px-2.5 py-1 text-[10px]"
                        >
                          {t('列出仓库', 'LIST REPOS')}
                        </button>
                        {!p.builtin && (
                          <button
                            aria-label={t('移除代码源', 'Remove Git provider')} disabled={!!busy}
                            onClick={() => window.confirm(t(`确认移除代码源 ${p.name}？`, `Remove Git provider ${p.name}?`)) && run(`dp-${p.id}`, async () => { await api.deleteGitProvider(p.id); refetchProviders(); return 'Provider removed'; })}
                            className="sw-btn-ghost p-1 hover:!border-rose-500 hover:!text-rose-400"
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        )}
                      </div>
                    </div>
                    {p.kind==='github' && <form className="flex flex-wrap gap-2" onSubmit={e=>{e.preventDefault();const repository=String(new FormData(e.currentTarget).get('repository')).trim();if(repository)run('gh-'+p.id,async()=>{await api.connectGithub(p.id,repository);await qc.invalidateQueries({queryKey:['repos']});return t('仓库已接入，已登记 Webhook 并提交索引任务。','Connected, webhook registered and indexing queued.')})}}>
<input required className="sw-field min-w-0 flex-1" name="repository" aria-label="GitHub repository" placeholder="owner/repository" list={'gh-'+p.id}/>
<datalist id={'gh-'+p.id}>{providerRepos[p.id]?.map(r=><option value={r.full_name} key={r.full_name}/>)}</datalist>
<button disabled={!!busy} className="sw-btn-ink px-3 py-1">{t('接入 GitHub 仓库','Connect GitHub repository')}</button></form>}
                    {providerRepos[p.id] && (
                      <div className="border border-[var(--sw-line)] bg-[var(--sw-recess)] p-2.5 max-h-40 overflow-y-auto space-y-1 text-[10px]">
                        {providerRepos[p.id].length === 0 && <p>{t('未发现可用仓库', 'No repositories found')}</p>}
                        {providerRepos[p.id].map((r: any, idx: number) => (
                          <div key={idx} className="flex justify-between gap-3 [overflow-wrap:anywhere] text-[var(--sw-ink)]">
                            <span>{r.full_name || r.path_with_namespace}</span>
                            <span className="text-[var(--sw-muted)]">{r.default_branch}</span>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </div>
          </div>
        )}

        {/* TAB 4: EPHEMERAL K8S JOB CONTAINER SANDBOX */}
        {tab === 'sandbox' && (
          <div className="space-y-5">
            <form
              onSubmit={(e) => {
                e.preventDefault();
                if (!jobPid) return;
                run('run-k8s-job', async () => {
                  const res = await api.runSandboxJob({
                    gitlab_project_id: jobPid,
                    git_ref: jobRef.trim(),
                    image: jobImage.trim() || undefined,
                    command: jobCmd.trim() || undefined,
                  });
                  refetchSbxJobs();
                  if (res.status !== 'succeeded' || res.exit_code !== 0) {
                    throw new Error(t(`沙箱任务 ${res.k8s_job_name} 未通过，退出码 ${res.exit_code}。`, `Sandbox job ${res.k8s_job_name} failed with exit code ${res.exit_code}.`));
                  }
                  return `K8S JOB ${res.k8s_job_name} (${res.image}) -> ${res.status} in ${(res.duration_ms / 1000).toFixed(1)}s`;
                });
              }}
              className="sw-panel p-4 grid grid-cols-1 md:grid-cols-5 gap-3 items-end font-mono text-xs"
            >
              <div>
                <label className="block sw-kicker mb-1">REPOSITORY</label>
                <select value={jobPid} onChange={e => {
                const pid = Number(e.target.value);
                setJobPid(pid);
                setJobRef(repos.find((r: any) => r.gitlab_project_id === pid)?.default_branch || 'main');
              }} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-[var(--sw-ink)]">
                  {repos.map((r: any) => (
                    <option key={r.gitlab_project_id} value={r.gitlab_project_id}>{r.path_with_namespace}</option>
                  ))}
                </select>
              </div>
              <div>
                <label className="block sw-kicker mb-1">BRANCH / SHA</label>
                <input value={jobRef} onChange={(e) => setJobRef(e.target.value)} className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-[var(--sw-ink)]" />
              </div>
              <div>
                <label className="block sw-kicker mb-1">{t('镜像 (留空读 .gitlab-ci.yml)', 'IMAGE (AUTO FROM CI YAML)')}</label>
                <input value={jobImage} onChange={(e) => setJobImage(e.target.value)} placeholder="python:3.12-slim" className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-[var(--sw-ink)]" />
              </div>
              <div>
                <label className="block sw-kicker mb-1">{t('测试命令 (留空自动识别)', 'TEST CMD (AUTO)')}</label>
                <input value={jobCmd} onChange={(e) => setJobCmd(e.target.value)} placeholder="python3 -m unittest" className="w-full border border-[var(--sw-line)] bg-[var(--sw-recess)] px-2.5 py-2 text-[var(--sw-ink)]" />
              </div>
              <button type="submit" disabled={!!busy || !jobPid || !jobRef.trim()} className="sw-btn-signal py-2 px-4">
                {busy === 'run-k8s-job' ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
                {t('启动临时 K8S JOB', 'RUN K8S JOB')}
              </button>
            </form>

            <div className="sw-panel">
              <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex justify-between text-[13px]">
                <span className="font-semibold text-[var(--sw-ink)]">EPHEMERAL BATCH/V1 SANDBOX JOBS (NS: {sbxJobsData?.namespace || 'shipwright-sandboxes'})</span>
                <button onClick={() => refetchSbxJobs()} className="text-[var(--sw-muted)] hover:text-[#ff4d00]">REFRESH</button>
              </div>
              <div className="divide-y divide-[var(--sw-line)]">
                {(sbxJobsData?.items || []).map((j: any) => (
                  <div key={j.id} className="p-4 space-y-2 font-mono text-xs">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        <span className="text-[var(--sw-ink)] font-semibold">{j.k8s_job_name}</span>
                        <span className={`px-1.5 py-0.5 text-[10px] ${statusPill(j.status === 'succeeded' ? 'success' : 'failed')}`}>{j.status.toUpperCase()}</span>
                        <span className="text-[10px] text-[#ff4d00]">{j.image}</span>
                      </div>
                      <span className="text-[10px] text-[var(--sw-muted)]">{j.project_path}@{j.git_ref} · {(j.duration_ms / 1000).toFixed(1)}s · {fmtTime(j.created_at, lang)}</span>
                    </div>
                    <pre className="border border-[var(--sw-line)] bg-[#050507] text-zinc-300 p-3 text-[10px] overflow-x-auto max-h-48 whitespace-pre-wrap">{j.logs_tail}</pre>
                  </div>
                ))}
                {(sbxJobsData?.items || []).length === 0 && (
                  <div className="p-8 text-center font-mono text-xs text-[var(--sw-muted)]">{t('尚未运行临时容器 Job，点击上方按钮即可在 shipwright-sandboxes 实时起容器跑单测', 'No sandbox Jobs executed yet')}</div>
                )}
              </div>
            </div>
          </div>
        )}

        {/* TAB 5: AUDIT & SYSTEM HEALTH */}
        {tab === 'audit' && (
          <div className="space-y-5">
            <SystemStatus />

            <div className="sw-panel">
              <div className="px-4 py-2.5 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center gap-2 text-[13px] font-semibold text-[var(--sw-ink)]">
                <History className="h-3.5 w-3.5 text-[#ff4d00]" />
                <span>{t('不可变操作审计流水', 'IMMUTABLE AUDIT LOG')}</span>
              </div>
              <div className="divide-y divide-[var(--sw-line)] max-h-96 overflow-y-auto text-[13px]">
                {(audits?.items || []).map((a: any) => (
                  <div key={a.id} className="px-4 py-2 flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-2.5">
                      <span className="text-[var(--sw-muted)]">{fmtTime(a.created_at, lang)}</span>
                      <span className="text-[var(--sw-ink)] font-semibold">{a.actor}</span>
                      <span className="border border-[var(--sw-line)] bg-[var(--sw-recess)] px-1.5 py-0.5 text-[#ff4d00]">{a.action}</span>
                      <span className="text-[var(--sw-muted)]">{a.target}</span>
                    </div>
                    <span className="text-[10px] text-[var(--sw-muted)] truncate max-w-md">{JSON.stringify(a.details)}</span>
                  </div>
                ))}
              </div>
            </div>
          </div>
        )}
      </div>
    </AppShell>
  );
}
