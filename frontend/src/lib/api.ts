import type { Lang } from './i18n';

export type ModelRole = 'review' | 'coding' | 'decision' | 'embedding' | 'rerank';
export type ModelProtocol = 'auto' | 'responses' | 'claude' | 'chat' | '';
export interface ModelChoice {
  provider: string;
  model: string;
  protocol: ModelProtocol;
  effort: string;
}
export interface Provider {
  id: string;
  label: string;
  endpoint: string | null;
  roles: ModelRole[];
  configured: boolean;
  catalog: boolean;
}
export type ModelOverrides = Partial<Record<ModelRole, ModelChoice>>;
export interface ModelSettings {
  revision: number;
  automatic_language: Lang;
  repo_languages?: Record<string, Lang>;
  updated_at: string | null;
  updated_by?: string | null;
  editable: boolean;
  active: Record<ModelRole, ModelChoice>;
  providers?: Provider[];
  defaults?: Record<ModelRole, ModelChoice>;
  overrides?: ModelOverrides;
}
export interface ModelProbe {
  ok: boolean;
  reason?: string;
  latency_ms?: number;
  detail?: { protocol?: ModelProtocol; dimensions?: number };
}
export class ApiError extends Error {
  constructor(message: string, readonly status: number) { super(message); }
}

export interface User {
  id: string;
  email: string;
  name: string;
  role: string;
  tenant_id: string;
  permissions: string[];
}

export interface PolicyConfig {
  auto_deploy_min_confidence: number;
  human_approval_threshold: number;
  require_prod_approval: boolean;
  auto_retry_flake: boolean;
  auto_heal_regression: boolean;
  auto_preview_mr: boolean;
  block_on_failed_ci: boolean;
}

const TOKEN_KEY = 'shipwright_v2_token';
const USER_KEY = 'shipwright_v2_user';

export function getToken(): string | null {
  if (typeof window === 'undefined') return null;
  return localStorage.getItem(TOKEN_KEY);
}

export function getStoredUser(): User | null {
  if (typeof window === 'undefined') return null;
  try {
    const raw = localStorage.getItem(USER_KEY);
    return raw ? JSON.parse(raw) : null;
  } catch {
    return null;
  }
}

export function setAuthSession(token: string, user: User) {
  localStorage.setItem(TOKEN_KEY, token);
  localStorage.setItem(USER_KEY, JSON.stringify(user));
}

export function clearAuthSession() {
  localStorage.removeItem(TOKEN_KEY);
  localStorage.removeItem(USER_KEY);
}

async function req<T = any>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  const headers: Record<string, string> = { 'Content-Type': 'application/json' };
  if (typeof document !== 'undefined') {
    headers['X-Shipwright-Language'] = document.documentElement.lang.startsWith('en') ? 'en' : 'zh';
  }
  const token = getToken();
  if (token) headers['Authorization'] = `Bearer ${token}`;

  const res = await fetch(path, {
    method,
    headers,
    signal,
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });

  if (res.status === 401 && !path.startsWith('/auth/login')) {
    clearAuthSession();
    if (typeof window !== 'undefined' && !window.location.pathname.startsWith('/login')) {
      window.location.href = '/login';
    }
    throw new Error(headers['X-Shipwright-Language'] === 'en' ? 'Session expired. Sign in again.' : '登录已过期，请重新登录');
  }

  const text = await res.text();
  let data: any = {};
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = { detail: text.slice(0, 200) };
    }
  }
  if (!res.ok) {
    throw new ApiError(data.detail || `HTTP ${res.status}`, res.status);
  }
  if (data?.poll && data.job_id) {
    const deadline = Date.now() + 25 * 60_000;
    while (Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 1500));
      const job = await req('GET', `/api/v3/jobs/${encodeURIComponent(data.job_id)}`);
      if (job.state === 'succeeded') return job.result as T;
      if (job.state === 'uncertain') throw new Error(headers['X-Shipwright-Language'] === 'en' ?
        `Verify task ${data.job_id} before submitting again.` : `任务 ${data.job_id} 执行结果待核对，请勿重复提交`);
      if (job.state === 'failed') throw new Error(job.error || (headers['X-Shipwright-Language'] === 'en' ? 'Task failed' : '执行失败'));
    }
    throw new Error(headers['X-Shipwright-Language'] === 'en' ? `Task ${data.job_id} is still running. Check back later.` : `任务 ${data.job_id} 仍在处理，可稍后查看结果`);
  }
  return data as T;
}

export const api = {
  login: async (email: string, password: string) => {
    const data = await req<{ access_token: string; user: User }>('POST', '/auth/login', { email, password });
    setAuthSession(data.access_token, data.user);
    return data;
  },
  logout: async () => {
    try { await req('POST', '/auth/logout'); } catch {}
    clearAuthSession();
  },
  me: () => req<User>('GET', '/auth/me'),

  overview: () => req<any>('GET', '/api/v2/overview'),
  models: () => req<ModelSettings>('GET', '/api/v3/models'),
  saveModels: (revision: number, overrides: ModelOverrides, automatic_language: Lang, repo_languages: Record<string, Lang>) =>
    req<ModelSettings>('PUT', '/api/v3/models', { revision, overrides, automatic_language, repo_languages }),
  probeModel: (role: ModelRole, choice: ModelChoice) => req<ModelProbe>('POST', '/api/v3/models/test', { role, choice }),
  modelList: (id: string, protocol: ModelProtocol) => req<{ items: string[] }>('GET', '/api/v3/models/providers/' + encodeURIComponent(id) + '?protocol=' + encodeURIComponent(protocol)),
  systemHealth: () => req<any>('GET', '/api/v2/system/health'),
  simulate: (gitlab_project_id: number, scenario: 'bug_mr' | 'risky_release') =>
    req<any>('POST', '/api/v2/playground/simulate', { gitlab_project_id, scenario }),

  gitlabProjects: () => req<{ items: any[] }>('GET', '/api/v2/gitlab/projects'),
  repos: () => req<{ items: any[] }>('GET', '/api/v2/repos'),
  connectRepo: (payload: { gitlab_project_id: number; register_webhook?: boolean; index_now?: boolean; deploy_image?: string | null; deploy_port?: number; health_path?: string }) =>
    req<any>('POST', '/api/v2/repos/connect', payload),
  indexRepo: (pid: number, force=false) => req<any>('POST', `/api/v2/repos/${pid}/index?force=${force}`),
  updateRepoConfig: (pid: number, payload: { deploy_image?: string | null; deploy_port?: number; health_path?: string }) => req<any>('PUT', `/api/v2/repos/${pid}/config`, payload),
  repoMrs: (pid: number,page=1,all=false) => req<{ items: any[];has_more:boolean }>('GET', `/api/v2/repos/${pid}/mrs?page=${page}&state=${all?'all':'opened'}`),
  pipelineJobs: (pid:number,id:number)=>req<{healable:boolean;failed_jobs:{id:number;name:string}[];total:number}>('GET',`/api/v2/repos/${pid}/pipelines/${id}/jobs`),
  republishReview: (id:string)=>req('POST',`/api/v2/reviews/${encodeURIComponent(id)}/republish`,{}),
  repoPipelines: (pid: number) => req<{ items: any[] }>('GET', `/api/v2/repos/${pid}/pipelines`),
  repoIssues: (pid: number) => req<{ items: any[] }>('GET', `/api/v2/repos/${pid}/issues`),

  review: (id: string) => req('GET', `/api/v2/reviews/${encodeURIComponent(id)}`),
  heal: (id: string) => req('GET', `/api/v2/heals/${encodeURIComponent(id)}`),
  job: (id: string) => req('GET', `/api/v3/jobs/${encodeURIComponent(id)}`),
  reviews: (pid?: number) => req<{ items: any[] }>('GET', pid ? `/api/v2/reviews?gitlab_project_id=${pid}` : '/api/v2/reviews'),
  triggerReview: (gitlab_project_id: number, mr_iid: number, post_to_gitlab = true, async_mode = true) =>
    req<any>('POST', '/api/v2/reviews/trigger', { gitlab_project_id, mr_iid, post_to_gitlab, async_mode }),
  aiFixReview: (id: string) => req<any>('POST', `/api/v2/reviews/${id}/ai-fix`, {}),
  mergeCheckReview: (id: string) => req<any>('GET', `/api/v2/reviews/${id}/merge-check`),
  resolveReviewConflicts: (id: string) => req<any>('POST', `/api/v2/reviews/${id}/resolve-conflicts`),
  mergeReviewMr: (id: string, comment = '') => req<any>('POST', `/api/v2/reviews/${id}/merge`, { comment }),
  closeReviewMr: (id: string, comment = '') => req<any>('POST', `/api/v2/reviews/${id}/close`, { comment }),

  heals: (pid?: number) => req<{ items: any[] }>('GET', pid ? `/api/v2/heals?gitlab_project_id=${pid}` : '/api/v2/heals'),
  triggerHeal: (gitlab_project_id: number, pipeline_id: number, job_id?: number, mr_iid?: number, async_mode = true) =>
    req<any>('POST', '/api/v2/heals/trigger', { gitlab_project_id, pipeline_id, job_id, mr_iid, async_mode }),

  issueToMr: (payload: { gitlab_project_id: number; title: string; description: string; issue_iid?: number; base_branch?: string }) =>
    req<any>('POST', '/api/v2/issues/code', payload),

  releaseSummary: ()=>req<{active:any[];pending:any[];transitions:any[]}>('GET','/api/v2/releases?view=summary'),
  releaseHistory: ()=>req<{history:any[]}>('GET','/api/v2/releases?view=history'),
  releaseDetails: (id:string)=>req('GET',`/api/v2/releases/${encodeURIComponent(id)}`),
  releases: (pid?: number, environment?: string) => {
    const qs = new URLSearchParams();
    if (pid) qs.set('gitlab_project_id', String(pid));
    if (environment) qs.set('environment', environment);
    const q = qs.toString();
    return req<{ active?: any[]; pending?: any[]; history?: any[]; items: any[] }>('GET', `/api/v2/releases${q ? `?${q}` : ''}`);
  },
  createRelease: (payload: { gitlab_project_id: number; environment: string; git_ref: string; commit_sha?: string; mr_iid?: number }) =>
    req<any>('POST', '/api/v2/releases', payload),
  approveRelease: (id: string, comment = '') => req<any>('POST', `/api/v2/releases/${id}/approve`, { comment }),
  rejectRelease: (id: string, comment = '') => req<any>('POST', `/api/v2/releases/${id}/reject`, { comment }),
  rollbackRelease: (id: string, reason: string) => req<any>('POST', `/api/v2/releases/${id}/rollback`, { reason }),
  refreshRelease: (id: string) => req<any>('POST', `/api/v2/releases/${id}/refresh`),
  destroyPreview: (id: string) => req<any>('DELETE', `/api/v2/releases/${id}`),

  memoryStats: () => req<any>('GET', '/api/v2/memory/stats'),
  memorySearch: (payload: { query: string; collection: string; gitlab_project_id?: number; top_k?: number; use_rerank?: boolean }) =>
    req<any>('POST', '/api/v2/memory/search', payload),
  recordIncident: (payload: { gitlab_project_id: number; title: string; summary: string; root_cause: string; resolution: string; files: string[] }) =>
    req<any>('POST', '/api/v2/memory/incidents', payload),
  graphOverview: (pid?: number) => req<any>('GET', pid ? `/api/v2/graph?gitlab_project_id=${pid}` : '/api/v2/graph'),

  getPolicy: () => req<PolicyConfig>('GET', '/api/v2/policy'),
  savePolicy: (cfg: PolicyConfig) => req<PolicyConfig>('PUT', '/api/v2/policy', cfg),
  auditLogs: () => req<{ items: any[] }>('GET', '/api/v2/audit'),
  users: () => req<{ items: User[] }>('GET', '/api/v2/users'),

  // v3 Enterprise Auth (GitLab OAuth2 + LDAP)
  authProviders: () => req<any>('GET', '/auth/providers'),
  gitlabOAuthStart: (redirect_uri?: string) =>
    req<any>('GET', `/auth/oauth/gitlab/start${redirect_uri ? `?redirect_uri=${encodeURIComponent(redirect_uri)}` : ''}`),
  async gitlabOAuthCallback(code: string, state: string, redirect_uri?: string) {
    const res = await req<{ access_token: string; user: User }>('POST', '/auth/oauth/gitlab/callback', { code, state, redirect_uri });
    if (typeof window !== 'undefined') { localStorage.setItem(TOKEN_KEY, res.access_token); localStorage.setItem(USER_KEY, JSON.stringify(res.user)); }
    return res;
  },
  async ldapLogin(username: string, password: string) {
    const res = await req<{ access_token: string; user: User }>('POST', '/auth/ldap/login', { username, password });
    if (typeof window !== 'undefined') { localStorage.setItem(TOKEN_KEY, res.access_token); localStorage.setItem(USER_KEY, JSON.stringify(res.user)); }
    return res;
  },

  // v3 Integrations (GitLab OAuth, LDAP, Feishu)
  getGitLabOAuth: () => req<any>('GET', '/api/v3/integrations/gitlab-oauth'),
  saveGitLabOAuth: (payload: any) => req<any>('PUT', '/api/v3/integrations/gitlab-oauth', payload),
  getLdap: () => req<any>('GET', '/api/v3/integrations/ldap'),
  saveLdap: (payload: any) => req<any>('PUT', '/api/v3/integrations/ldap', payload),
  testLdap: (payload: any) => req<any>('POST', '/api/v3/integrations/ldap/test', payload),
  getFeishu: () => req<any>('GET', '/api/v3/integrations/feishu'),
  saveFeishu: (payload: any) => req<any>('PUT', '/api/v3/integrations/feishu', payload),
  testFeishu: (payload: any) => req<any>('POST', '/api/v3/integrations/feishu/test', payload),

  // v3 Per-Repo RBAC
  v3Users: () => req<{ items: any[] }>('GET', '/api/v3/rbac/users'),
  v3UpsertUser: (payload: any) => req<any>('POST', '/api/v3/rbac/users', payload),
  v3RbacBindings: () => req<{ items: any[] }>('GET', '/api/v3/rbac/bindings'),
  v3UpsertRbac: (payload: any) => req<any>('PUT', '/api/v3/rbac/bindings', payload),
  v3DeleteRbac: (id: string) => req<any>('DELETE', `/api/v3/rbac/bindings/${id}`),

  // v3 Multi-Provider Git (GitLab / GitHub)
  jobs: (query:string, signal?:AbortSignal) => req<{items:any[];admin:boolean}>('GET','/api/v3/jobs?'+query,undefined,signal),
  events: (id:string,after:number)=>req<{items:any[];state:string}>('GET',`/api/v3/jobs/${id}/events?after=${after}`),
  jobAction: (id:string,action:string,note:string)=>req<{id:string}>('POST',`/api/v3/jobs/${id}/action`,{action,note}),
  usage: (query:string)=>req<{items:any[]}>('GET','/api/v3/usage?'+query),
  options: (pid:number)=>req<any>('GET',`/api/v3/options/${pid}`),
  saveOptions: (pid:number,revision:number,settings:any)=>req<any>('PUT',`/api/v3/options/${pid}`,{revision,settings}),
  connectGithub: (id:string, repository:string)=>req<any>('POST',`/api/v3/git-providers/${id}/connect`,{repository}),
  gitProviders: () => req<{ items: any[] }>('GET', '/api/v3/git-providers'),
  saveGitProvider: (payload: any) => req<any>('POST', '/api/v3/git-providers', payload),
  deleteGitProvider: (id: string) => req<any>('DELETE', `/api/v3/git-providers/${id}`),
  testGitProvider: (id: string) => req<any>('POST', `/api/v3/git-providers/${id}/test`, {}),
  gitProviderRepos: (id: string) => req<{ items: any[] }>('GET', `/api/v3/git-providers/${id}/repos`),

  // v3 Ephemeral k8s Job Sandbox
  sandboxJobs: () => req<{ items: any[]; namespace: string }>('GET', '/api/v3/sandbox/jobs'),
  runSandboxJob: (payload: { gitlab_project_id: number; git_ref?: string; image?: string; command?: string }) =>
    req<any>('POST', '/api/v3/sandbox/jobs/run', payload),

  // v3 Canary Progressive Rollout
  startCanary: (id: string, git_ref: string, weight_pct: number) =>
    req<any>('POST', `/api/v3/releases/${id}/canary`, { git_ref, weight_pct }),
  promoteCanary: (id: string) => req<any>('POST', `/api/v3/releases/${id}/canary/promote`, {}),
  abortCanary: (id: string) => req<any>('POST', `/api/v3/releases/${id}/canary/abort`, {}),

  // v3 Runtime SLO Watchdog & Auto-Rollback
  getSloConfig: () => req<any>('GET', '/api/v3/slo/config'),
  saveSloConfig: (payload: any) => req<any>('PUT', '/api/v3/slo/config', payload),
  sloSnapshots: () => req<{ items: any[] }>('GET', '/api/v3/slo/snapshots'),
  evaluateSlo: (simulate_breach = false) => req<{ items: any[] }>('POST', '/api/v3/slo/evaluate', { simulate_breach }),
};

export function fmtTime(iso?: string | null, lang: 'zh' | 'en' = 'zh'): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(lang === 'en' ? 'en-US' : 'zh-CN', {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    hour12: false,
  });
}

export function statusPill(status: string): string {
  const s = (status || '').toLowerCase();
  if (['healthy', 'live', 'auto_approved', 'completed', 'fix_mr_opened', 'success', 'passed', 'approved', 'not_required', 'merged'].includes(s)) {
    return 'border border-emerald-700/40 dark:border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-400';
  }
  if (['waiting_approval', 'requires_approval', 'pending', 'running', 'fixing', 'deploying', 'medium', 'degraded', 'retried_flake', 'needs_reconciliation', 'incomplete', 'interrupted'].includes(s)) {
    return 'border border-amber-700/40 dark:border-amber-500/35 bg-amber-500/10 text-amber-700 dark:text-amber-300';
  }
  if (['blocked', 'failed', 'critical', 'high', 'rejected', 'rolled_back', 'no_fix_found', 'closed'].includes(s)) {
    return 'border border-rose-700/40 dark:border-rose-500/40 bg-rose-500/10 text-rose-700 dark:text-rose-400';
  }
  return 'border border-zinc-400/40 dark:border-zinc-700 bg-zinc-500/10 text-zinc-600 dark:text-zinc-400';
}

export function statusLabel(status: string, lang: 'zh' | 'en' = 'zh'): string {
  const zhMap: Record<string, string> = {
    expired: '审批已过期',
    deploying: '正在部署',
    canary_approved: '灰度已批准',
    healthy: '运行健康',
    live: '运行中',
    degraded: '状态降级',
    waiting_approval: '待人工审批',
    requires_approval: '需人工复核',
    auto_approved: '自动放行',
    approved: '已通过',
    blocked: '门禁已阻断',
    rolled_back: '已真实回滚',
    superseded: '已被新版本替代',
    destroyed: '已销毁回收',
    fix_mr_opened: '已提 Fix MR',
    retried_flake: '已请求重试',
    needs_reconciliation: '待核对',
    interrupted: '任务中断',
    incomplete: '审查未完成',
    needs_manual: '需人工介入',
    no_fix_found: '未找到补丁',
    completed: '审查完成',
    running: '执行中',
    fixing: 'Agent 修复中',
    merged: '已合并',
    closed: '已打回关闭',
    failed: '失败',
    success: '通过',
  };
  const enMap: Record<string, string> = {
    expired: 'EXPIRED',
    deploying: 'DEPLOYING',
    canary_approved: 'CANARY APPROVED',
    healthy: 'HEALTHY',
    live: 'LIVE',
    degraded: 'DEGRADED',
    waiting_approval: 'APPROVAL REQ',
    requires_approval: 'HUMAN REVIEW',
    auto_approved: 'Auto-approved',
    approved: 'Approved',
    blocked: 'BLOCKED',
    rolled_back: 'ROLLED BACK',
    superseded: 'SUPERSEDED',
    destroyed: 'DESTROYED',
    fix_mr_opened: 'FIX MR OPENED',
    retried_flake: 'RETRY REQUESTED',
    needs_reconciliation: 'CHECK REQUIRED',
    interrupted: 'INTERRUPTED',
    incomplete: 'INCOMPLETE',
    needs_manual: 'MANUAL TRIAGE',
    no_fix_found: 'NO FIX FOUND',
    completed: 'COMPLETED',
    running: 'RUNNING',
    fixing: 'AGENT FIXING',
    merged: 'MERGED',
    closed: 'CLOSED',
    failed: 'FAILED',
    success: 'PASSED',
  };
  const key = (status || '').toLowerCase();
  return (lang === 'en' ? enMap[key] : zhMap[key]) || status;
}
