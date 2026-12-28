'use client';

import React, { useEffect, useRef, useState } from 'react';
import Link from 'next/link';
import { usePathname, useRouter } from 'next/navigation';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Activity, ArrowUpRight, Check, ChevronDown, Loader2, LogOut, Menu, Moon, RefreshCw, Sun, X } from 'lucide-react';
import { api, getStoredUser, getToken, User } from '@/lib/api';
import { useI18n } from '@/lib/i18n';

const NAV = [
  { href: '/feed', zh: '交付总览', en: 'Overview' },
  { href: '/reviews', zh: '审查与自愈', en: 'Reviews & CI' },
  { href: '/releases', zh: '发布环境', en: 'Environments' },
  { href: '/memory', zh: '图谱与策略', en: 'Graph & Policy' },
  { href: '/jobs', zh: '任务中心', en: 'Jobs' },
  { href: '/settings', zh: '系统设置', en: 'Settings' },
  { href: '/guide', zh: '使用指南', en: 'Guide' },
];

export function SystemStatus({ compact = false }: { compact?: boolean }) {
  const { t, lang } = useI18n();
  const { data, isError, isFetching, refetch, dataUpdatedAt } = useQuery({
    queryKey: ['system-health'],
    queryFn: api.systemHealth,
    enabled: false,
    retry: false,
  });
  const probes = [
    [t('控制面', 'Control plane'), data?.control_plane], ['GitLab', data?.gitlab], ['Kubernetes', data?.k8s],
    [t('审查服务', 'Review'), data?.a100?.qwen4], [t('编码服务', 'Coding'), data?.a100?.muse],
    [t('决策服务', 'Decision'), data?.a100?.decision], [t('向量化', 'Embedding'), data?.a100?.embedding],
    [t('重排', 'Reranking'), data?.a100?.rerank], ['Qdrant', data?.a100?.qdrant], ['Neo4j', data?.a100?.neo4j],
  ];
  const online = probes.filter(([, p]) => p?.ok === true).length;
  return (
    <section className={compact ? '' : 'sw-panel rounded-lg'}>
      <div className="flex flex-wrap items-center justify-between px-4 py-3 gap-3">
        <div className="font-semibold text-sm">{t('服务状态', 'Service status')}</div>
        <button type="button" onClick={() => refetch()} disabled={isFetching} className="sw-btn-ghost px-3 py-2">
          <RefreshCw className={`h-3.5 w-3.5 ${isFetching ? 'animate-spin' : ''}`} />
          {isFetching ? t('检查中', 'Checking') : t('检查服务', 'Run checks')}
        </button>
      </div>
      <p className="text-xs leading-5 text-[var(--sw-muted)] px-4 pb-3">
        {t('检查模型列表、决策、向量与重排服务，结果共享 60 秒。', 'Checks cover model catalogs, decision, embedding and reranking. Results are shared for 60 seconds.')}
      </p>
      {isError && <p role="alert" className="px-4 pb-3 text-sm text-rose-500">{t('本次检查失败，请稍后重试。', 'Check failed. Please retry.')}</p>}
      {data && (
        <>
          <div className="flex justify-between gap-2 border-y border-[var(--sw-line)] bg-[var(--sw-recess)] px-4 py-2 text-xs text-[var(--sw-muted)]">
            <span>{online}/{probes.length} {t('检查通过', 'checks passed')}</span>
            <span>{t('上次检查', 'Last checked')} {new Date(dataUpdatedAt-(data.age_seconds??0)*1000).toLocaleTimeString(lang === 'zh' ? 'zh-CN' : 'en-US')}</span>
          </div>
          <div className={`grid gap-x-6 px-4 py-2 ${compact ? '' : 'sm:grid-cols-2'}`}>
            {probes.map(([name, p]) => (
              <div key={name} className="flex items-center gap-2 py-1.5 text-[13px]">
                <span className={`h-2 w-2 rounded-full ${p?.ok === true ? 'bg-emerald-500' : p?.ok === false ? 'bg-rose-500' : 'bg-zinc-500'}`} />
                <span className="flex-1">{name}</span>
                <span className="text-xs tabular-nums text-[var(--sw-muted)]">
                  {p?.ok === true ? (p?.check === 'catalog' ? t('列表已匹配', 'Listed') : t('正常', 'OK')) : p?.ok === false ? (p?.check === 'catalog' ? t('列表未匹配', 'Not listed') : t('异常', 'Failed')) : t('未确认', 'Unknown')}
                  {p?.latency_ms != null && ` · ${Math.round(p.latency_ms)} ms`}
                </span>
              </div>
            ))}
          </div>
        </>
      )}
    </section>
  );
}

export function AppShell({ children }: { children: React.ReactNode }) {
  const pathname = usePathname();
  const router = useRouter();
  const cache = useQueryClient();
  const { lang, toggleLang, t } = useI18n();
  const [user, setUser] = useState<User | null>(null);
  const [ready, setReady] = useState(false);
  const [dark, setDark] = useState(true);
  const [panel, setPanel] = useState<'nav' | 'health' | null>(null);
  const navButton = useRef<HTMLButtonElement>(null);
  const healthButton = useRef<HTMLButtonElement>(null);
  const header = useRef<HTMLElement>(null);

  useEffect(() => {
    if (!getToken()) { router.replace('/login'); return; }
    setUser(getStoredUser());
    setReady(true);
    api.me().then(setUser).catch(() => {});
    const isDark = localStorage.getItem('shipwright_theme_v3') !== 'light';
    setDark(isDark);
    document.documentElement.classList.toggle('dark', isDark);
  }, [router]);

  useEffect(() => {
    if (!panel) return;
    function outside(e: PointerEvent) { if (!header.current?.contains(e.target as Node)) setPanel(null); }
    function escape(e: KeyboardEvent) {
      if (e.key !== 'Escape') return;
      (panel === 'nav' ? navButton : healthButton).current?.focus();
      setPanel(null);
    }
    document.addEventListener('pointerdown', outside);
    document.addEventListener('keydown', escape);
    return () => {
      document.removeEventListener('pointerdown', outside);
      document.removeEventListener('keydown', escape);
    };
  }, [panel]);

  function toggleTheme() {
    setDark(!dark);
    localStorage.setItem('shipwright_theme_v3', !dark ? 'dark' : 'light');
    document.documentElement.classList.toggle('dark', !dark);
  }

  async function logout() {
    await api.logout();
    cache.clear();
    router.replace('/login');
  }

  if (!ready) return <div className="min-h-screen grid place-content-center"><Loader2 aria-label={t('加载中', 'Loading')} className="h-6 w-6 animate-spin" /></div>;
  const statusLabel = t('服务状态', 'Services');
  const menuLabel = t('导航菜单', 'Navigation menu');
  const themeLabel = dark ? t('切换浅色', 'Light theme') : t('切换深色', 'Dark theme');
  const signOut = t('退出登录', 'Sign out');
  const langLabel = t('Switch to English', '切换到中文');
  const navLinks = (small: boolean) => NAV.map(item => {
    const active = pathname === item.href;
    return <Link key={item.href} href={item.href} onClick={() => setPanel(null)}
      aria-current={active ? 'page' : undefined}
      className={`flex items-center gap-2 font-medium text-sm transition-colors ${small ? 'rounded-md px-4 py-3 justify-between' : 'border-b-2 px-3.5 pt-0.5'} ${active
        ? 'border-[var(--sw-accent)] text-[var(--sw-ink)] bg-[var(--sw-active)]'
        : 'border-transparent text-[var(--sw-muted)] hover:text-[var(--sw-ink)] hover:bg-[var(--sw-bg)]'}`}>
      {t(item.zh,item.en)}{active && small && <Check className="h-4 w-4 text-[var(--sw-accent)]" />}
    </Link>;
  });

  return (
    <div className="min-h-screen flex flex-col">
      <a href="#workspace" className="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 sw-panel p-2">{t('跳转到正文', 'Skip to content')}</a>
      <header ref={header} className="sticky top-0 z-40 border-b border-[var(--sw-line)] bg-[var(--sw-surface)]">
        <div className="max-w-[1440px] mx-auto flex h-14 items-center gap-1 px-2 sm:px-5 xl:gap-5">
          <button ref={navButton} aria-label={menuLabel} aria-controls="nav-menu" aria-expanded={panel === 'nav'}
            onClick={() => setPanel(panel === 'nav' ? null : 'nav')} className="sw-icon-btn xl:hidden">
            {panel === 'nav' ? <X /> : <Menu />}
          </button>
          <Link href="/feed" className="flex gap-2 items-center shrink-0" aria-label="Shipwright">
            <span className="flex h-6 w-6 items-center justify-center rounded-md bg-[#ff591c] text-[#140c08] text-sm font-black">S</span>
            <span className="brand text-sm font-semibold tracking-tight">Shipwright</span>
          </Link>
          <nav aria-label={menuLabel} className="hidden xl:flex self-stretch">{navLinks(false)}</nav>
          <div className="ml-auto flex items-center sm:gap-1">
            <button ref={healthButton} type="button" aria-label={statusLabel} title={statusLabel} aria-expanded={panel === 'health'} aria-controls="health-menu"
              onClick={() => setPanel(panel === 'health' ? null : 'health')} className="sw-icon-btn sm:!w-auto sm:px-3 gap-2">
              <Activity /><span className="hidden sm:inline">{statusLabel}</span><ChevronDown className="hidden sm:inline !h-3.5 !w-3.5" />
            </button>
            <button onClick={toggleLang} aria-label={langLabel} title={langLabel} className="sw-icon-btn">{lang === 'zh' ? 'EN' : '中文'}</button>
            <button onClick={toggleTheme} title={themeLabel} aria-label={themeLabel} className="sw-icon-btn">{dark ? <Sun /> : <Moon />}</button>
            <div className="hidden lg:block border-l border-[var(--sw-line)] ml-2 pl-4 mr-1 text-[13px] max-w-[130px] truncate">{user?.name || user?.email}</div>
            <button type="button" onClick={logout} title={signOut} aria-label={signOut} className="sw-icon-btn"><LogOut /></button>
          </div>
          {panel === 'nav' && (
            <nav id="nav-menu" aria-label={menuLabel} className="absolute left-2 top-full p-2 w-[min(340px,calc(100vw-1rem))] sw-panel rounded-lg shadow-xl max-h-[80dvh] overflow-auto xl:hidden">
              {navLinks(true)}
              <div className="p-3 mt-2 border-t border-[var(--sw-line)] text-xs text-[var(--sw-muted)] break-all">{user?.name || user?.email}</div>
            </nav>
          )}
          {panel === 'health' && (
            <div id="health-menu" className="absolute top-full right-2 sm:right-5 w-[min(390px,calc(100vw-1rem))] sw-panel shadow-2xl rounded-lg max-h-[80dvh] overflow-auto">
              <SystemStatus compact />
              <Link href="/settings#models" onClick={() => setPanel(null)} className="flex items-center justify-between gap-2 p-4 border-t border-[var(--sw-line)] text-sm font-medium hover:text-[var(--sw-accent)]">
                {t('模型配置', 'Model settings')}<ArrowUpRight className="h-4 w-4" />
              </Link>
            </div>
          )}
        </div>
      </header>
      <main id="workspace" className="flex-1 w-full min-w-0 max-w-[1440px] mx-auto px-4 sm:px-6 py-5 sm:py-7">{children}</main>
    </div>
  );
}
