'use client';

import React, { createContext, useContext, useEffect, useState } from 'react';

export type Lang = 'zh' | 'en';

interface I18nCtx {
  lang: Lang;
  setLang: (l: Lang) => void;
  toggleLang: () => void;
  t: (zh: string, en: string) => string;
}

const Ctx = createContext<I18nCtx>({
  lang: 'zh',
  setLang: () => {},
  toggleLang: () => {},
  t: (zh) => zh,
});

export function I18nProvider({ children }: { children: React.ReactNode }) {
  const [lang, setLangState] = useState<Lang>('zh');

  useEffect(() => {
    const saved = typeof window !== 'undefined' ? localStorage.getItem('shipwright_lang') : null;
    if (saved === 'en' || saved === 'zh') {
      setLangState(saved);
      document.documentElement.lang = saved === 'en' ? 'en' : 'zh-CN';
    }
  }, []);

  function setLang(next: Lang) {
    setLangState(next);
    if (typeof window !== 'undefined') {
      localStorage.setItem('shipwright_lang', next);
      document.documentElement.lang = next === 'en' ? 'en' : 'zh-CN';
    }
  }

  function toggleLang() {
    setLang(lang === 'zh' ? 'en' : 'zh');
  }

  function t(zh: string, en: string) {
    return lang === 'en' ? en : zh;
  }

  return <Ctx.Provider value={{ lang, setLang, toggleLang, t }}>{children}</Ctx.Provider>;
}

export function useI18n() {
  return useContext(Ctx);
}
