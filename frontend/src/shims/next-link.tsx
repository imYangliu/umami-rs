import type { AnchorHTMLAttributes, MouseEvent, ReactNode } from 'react';
import { useRouter } from './next-navigation';

export interface LinkProps extends Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'href'> {
  href: string | { pathname?: string; query?: Record<string, string | number | undefined> };
  replace?: boolean;
  prefetch?: boolean;
  scroll?: boolean;
  children?: ReactNode;
}

function formatHref(href: LinkProps['href']): string {
  if (typeof href === 'string') return href;
  const pathname = href.pathname || '/';
  if (!href.query) return pathname;
  const sp = new URLSearchParams();
  for (const [k, v] of Object.entries(href.query)) {
    if (v !== undefined) sp.set(k, String(v));
  }
  const q = sp.toString();
  return q ? `${pathname}?${q}` : pathname;
}

export default function Link({
  href,
  replace,
  prefetch: _prefetch,
  scroll: _scroll,
  onClick,
  target,
  ...rest
}: LinkProps) {
  const router = useRouter();
  const url = formatHref(href);

  const handleClick = (e: MouseEvent<HTMLAnchorElement>) => {
    onClick?.(e);
    if (
      e.defaultPrevented ||
      e.button !== 0 ||
      e.metaKey ||
      e.ctrlKey ||
      e.shiftKey ||
      e.altKey ||
      (target && target !== '_self') ||
      /^https?:\/\//i.test(url) ||
      url.startsWith('mailto:') ||
      url.startsWith('tel:') ||
      url.startsWith('#')
    ) {
      return;
    }
    e.preventDefault();
    if (replace) {
      router.replace(url);
    } else {
      router.push(url);
    }
  };

  return <a href={url} target={target} onClick={handleClick} {...rest} />;
}
