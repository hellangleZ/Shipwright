'use client';

import React, { useEffect, useRef, useState } from 'react';
import { useRouter } from 'next/navigation';
import { ArrowRight, GitBranch, KeyRound, Loader2, ShieldCheck } from 'lucide-react';
import { api } from '@/lib/api';
import { useI18n } from '@/lib/i18n';

export default function LoginPage() {
  const router = useRouter();
  const { lang, toggleLang, t } = useI18n();
  const [mode, setMode] = useState<'local' | 'ldap'>('local');
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [loading, setLoading] = useState(false);
  const [oauthLoading, setOauthLoading] = useState(false);
  const [error, setError] = useState('');
  const oauthStarted = useRef(false);
  const [providers, setProviders] = useState<any>(null);

  useEffect(() => {
    api.authProviders().then(setProviders).catch(() => {});

    // Handle real GitLab OAuth 2.0 callback (?code=...&state=...)
    if (typeof window !== 'undefined') {
      const qs = new URLSearchParams(window.location.search);
      const code = qs.get('code');
      const state = qs.get('state');
      if (code && state && !oauthStarted.current) {
        oauthStarted.current = true;
        setOauthLoading(true);
        const redirectUri = `${window.location.origin}/login`;
        api
          .gitlabOAuthCallback(code, state, redirectUri)
          .then(() => {
            router.replace('/feed');
          })
          .catch((err: any) => {
            setError(err.message || 'GitLab OAuth callback failed');
            setOauthLoading(false);
          });
      }
    }
  }, [router]);

  async function onSubmit(e: React.FormEvent) {
    e.preventDefault();
    setError('');
    setLoading(true);
    try {
      if (mode === 'ldap') {
        await api.ldapLogin(email, password);
      } else {
        await api.login(email, password);
      }
      router.replace('/feed');
    } catch (err: any) {
      setError(err.message || t('账号或密码错误', 'Invalid credentials'));
    } finally {
      setLoading(false);
    }
  }

  async function handleGitLabOAuth() {
    setError('');
    setOauthLoading(true);
    try {
      const redirectUri = typeof window !== 'undefined' ? `${window.location.origin}/login` : undefined;
      const res = await api.gitlabOAuthStart(redirectUri);
      if (res.authorize_url) {
        window.location.href = res.authorize_url;
      } else {
        throw new Error(t('GitLab 未返回登录地址。', 'GitLab did not return a sign-in URL.'));
      }
    } catch (err: any) {
      setError(err.message || 'Failed to start GitLab OAuth');
      setOauthLoading(false);
    }
  }

  return (
    <div className="min-h-screen sw-grid-bg flex items-center justify-center p-6">
      <div className="w-full max-w-md sw-panel overflow-hidden">
        <div className="px-6 py-4 border-b border-[var(--sw-line)] bg-[var(--sw-recess)] flex items-center justify-between">
          <div className="flex items-center gap-2.5">
            <span className="h-5 w-5 rounded-[2px] bg-[#ff4d00] text-[#09090b] flex items-center justify-center font-mono font-bold text-xs">
              S
            </span>
            <span className="text-base font-semibold tracking-tight text-[var(--sw-ink)]">
              Shipwright
            </span>
          </div>
          <button
            type="button"
            onClick={toggleLang}
            className="text-sm rounded-md border border-[var(--sw-line)] px-3 py-2 text-[var(--sw-muted)] hover:text-[var(--sw-ink)]"
          >
            <span className={lang === 'zh' ? 'text-[#ff4d00] font-semibold' : ''}>中</span>
            {' / '}
            <span className={lang === 'en' ? 'text-[#ff4d00] font-semibold' : ''}>EN</span>
          </button>
        </div>

        <div className="p-6 space-y-5">
          <h1 className="text-2xl font-semibold tracking-tight">{t('登录控制台', 'Sign in')}</h1>
          {providers?.ldap?.enabled && (
          <div className="grid grid-cols-2 border border-[var(--sw-line)] divide-x divide-[var(--sw-line)]">
            <button
              type="button"
              onClick={() => { setMode('local'); setPassword(''); setError(''); }}
              className={`py-2 font-mono text-[11px] uppercase flex items-center justify-center gap-1.5 ${
                mode === 'local' ? 'bg-[var(--sw-ink)] text-[var(--sw-bg)] font-semibold' : 'text-[var(--sw-muted)] hover:text-[var(--sw-ink)]'
              }`}
            >
              <KeyRound className="h-3 w-3" /> {t('本地账号', 'LOCAL')}
            </button>
            <button
              type="button"
              onClick={() => { setMode('ldap'); setPassword(''); setError(''); }}
              className={`py-2 font-mono text-[11px] uppercase flex items-center justify-center gap-1.5 ${
                mode === 'ldap' ? 'bg-[var(--sw-ink)] text-[var(--sw-bg)] font-semibold' : 'text-[var(--sw-muted)] hover:text-[var(--sw-ink)]'
              }`}
            >
              <ShieldCheck className="h-3 w-3" /> LDAP v3
              {providers?.ldap?.enabled && <span className="h-1.5 w-1.5 rounded-[1px] bg-emerald-500" />}
            </button>
          </div>)}

          <form onSubmit={onSubmit} className="space-y-4">
            <div>
              <label htmlFor="account" className="sw-label">
                {mode === 'ldap' ? t('LDAP 用户名', 'LDAP username') : t('账号', 'Account')}
              </label>
              <input
                id="account"
                autoComplete="username"
                type="text"
                required
                value={email}
                onChange={(e) => setEmail(e.target.value)}
                className="sw-field"
                placeholder={t('输入账号', 'Enter your account')}
              />
            </div>
            <div>
              <label htmlFor="password" className="sw-label">{t('密码', 'Password')}</label>
              <input
                id="password"
                autoComplete="current-password"
                type="password"
                required
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                className="sw-field"
                placeholder={t('输入登录密码', 'Enter password')}
              />
            </div>
            {error && (
              <div className="border border-rose-500/40 bg-rose-500/10 px-3 py-2 font-mono text-xs text-rose-400">
                <span role="alert">{error}</span>
              </div>
            )}
            <button type="submit" disabled={loading || oauthLoading} className="w-full sw-btn-signal py-2.5">
              {loading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
              <span>{mode === 'ldap' ? t('使用 LDAP 登录', 'Sign in with LDAP') : t('登录', 'Sign in')}</span>
              {!loading && <ArrowRight className="h-3.5 w-3.5" />}
            </button>
          </form>

          {providers?.gitlab_oauth?.enabled && (
          <div className="pt-3 border-t border-[var(--sw-line)] space-y-2">
            <div className="sw-kicker text-center">{t('单点登录', 'Single sign-on')}</div>
            <button
              type="button"
              disabled={loading || oauthLoading}
              onClick={handleGitLabOAuth}
              className="w-full sw-btn-ghost py-2.5 hover:!border-[#ff4d00]"
            >
              {oauthLoading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <GitBranch className="h-3.5 w-3.5 text-[#ff4d00]" />}
              <span>{t('使用 GitLab 登录', 'Sign in with GitLab')}</span>
            </button>
          </div>)}
        </div>
      </div>
    </div>
  );
}
