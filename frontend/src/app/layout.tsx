'use client';

import React, { useState } from 'react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { I18nProvider } from '@/lib/i18n';
import './globals.css';

export default function RootLayout({ children }: { children: React.ReactNode }) {
  const [qc] = useState(
    () =>
      new QueryClient({
        defaultOptions: {
          queries: { retry: 1, refetchOnWindowFocus: false, staleTime: 10_000 },
        },
      })
  );

  return (
    <html lang="zh-CN" className="dark">
      <head>
        <title>Shipwright · CI/CD</title>
        <meta name="viewport" content="width=device-width, initial-scale=1" />
        <link rel="icon" href="data:," />
      </head>
      <body>
        <I18nProvider>
          <QueryClientProvider client={qc}>{children}</QueryClientProvider>
        </I18nProvider>
      </body>
    </html>
  );
}
