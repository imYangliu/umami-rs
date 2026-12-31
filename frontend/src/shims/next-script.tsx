import { useEffect } from 'react';

export interface ScriptProps {
  src?: string;
  id?: string;
  strategy?: string;
  [key: string]: any;
}

export default function Script({ src, id, strategy: _strategy, children, ...rest }: ScriptProps) {
  useEffect(() => {
    if (!src) return;
    if (id && document.getElementById(id)) return;
    const el = document.createElement('script');
    el.src = src;
    el.async = true;
    if (id) el.id = id;
    for (const [k, v] of Object.entries(rest)) {
      if (k.startsWith('data-') && v !== undefined && v !== null) {
        el.setAttribute(k, String(v));
      }
    }
    document.body.appendChild(el);
    return () => {
      el.remove();
    };
  }, [src, id]);

  return null;
}
