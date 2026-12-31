import '@umami/react-zen/styles.full.css';
import '@/app/global.css';
import { StrictMode, Suspense, useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { Providers } from '@/app/Providers';
import type { Config } from '@/components/hooks/useConfig';
import { AppRouter } from './router';

const DEFAULT_CONFIG: Config = {
  cloudMode: false,
  privateMode: false,
  sessionDeletionEnabled: true,
  telemetryDisabled: true,
  updatesDisabled: true,
};

function Bootstrap() {
  const [config, setConfig] = useState<Config | null>(null);

  useEffect(() => {
    let active = true;
    fetch('/api/config', { cache: 'no-store' })
      .then(r => (r.ok ? r.json() : DEFAULT_CONFIG))
      .then(data => {
        if (active) setConfig({ ...DEFAULT_CONFIG, ...data });
      })
      .catch(() => {
        if (active) setConfig(DEFAULT_CONFIG);
      });
    return () => {
      active = false;
    };
  }, []);

  if (!config) return null;

  return (
    <Suspense fallback={null}>
      <Providers config={config} flags={{}}>
        <AppRouter />
      </Providers>
    </Suspense>
  );
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Bootstrap />
  </StrictMode>,
);
