import { useSyncExternalStore } from 'react';

const NAV_EVENT = 'umami-rs:navigation';

function notify() {
  window.dispatchEvent(new Event(NAV_EVENT));
}

if (typeof window !== 'undefined' && !(window as any).__umamiRsHistoryPatched) {
  (window as any).__umamiRsHistoryPatched = true;
  const origPush = window.history.pushState.bind(window.history);
  const origReplace = window.history.replaceState.bind(window.history);
  window.history.pushState = (...args: Parameters<History['pushState']>) => {
    origPush(...args);
    notify();
  };
  window.history.replaceState = (...args: Parameters<History['replaceState']>) => {
    origReplace(...args);
    notify();
  };
}

function subscribe(cb: () => void) {
  window.addEventListener('popstate', cb);
  window.addEventListener(NAV_EVENT, cb);
  return () => {
    window.removeEventListener('popstate', cb);
    window.removeEventListener(NAV_EVENT, cb);
  };
}

export function usePathname(): string {
  return useSyncExternalStore(
    subscribe,
    () => window.location.pathname,
    () => '/',
  );
}

export function useSearchParams(): URLSearchParams {
  const search = useSyncExternalStore(
    subscribe,
    () => window.location.search,
    () => '',
  );
  return new URLSearchParams(search);
}

function toUrl(href: string): string {
  if (/^https?:\/\//i.test(href)) {
    return href;
  }
  return href.startsWith('/') ? href : `/${href}`;
}

export function useRouter() {
  return {
    push(href: string, _opts?: { scroll?: boolean }) {
      const target = toUrl(href);
      if (/^https?:\/\//i.test(target)) {
        window.location.assign(target);
        return;
      }
      window.history.pushState({}, '', target);
    },
    replace(href: string, _opts?: { scroll?: boolean }) {
      const target = toUrl(href);
      if (/^https?:\/\//i.test(target)) {
        window.location.replace(target);
        return;
      }
      window.history.replaceState({}, '', target);
    },
    back() {
      window.history.back();
    },
    forward() {
      window.history.forward();
    },
    refresh() {
      notify();
    },
    prefetch(_href: string) {},
  };
}

export function redirect(href: string): never {
  window.history.replaceState({}, '', toUrl(href));
  throw new Error(`__REDIRECT__:${href}`);
}

export function notFound(): never {
  throw new Error('__NOT_FOUND__');
}
