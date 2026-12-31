import { cpSync, existsSync, mkdirSync, readdirSync, rmSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const localVendor = path.resolve(__dirname, '../../vendor/umami');
const localClone = path.resolve(__dirname, '.umami-upstream');
const umamiDir =
  process.env.UMAMI_DIR || (existsSync(path.join(localVendor, 'src')) ? localVendor : localClone);

function copyUpstreamPublic() {
  return {
    name: 'copy-upstream-public',
    closeBundle() {
      const srcPublic = path.join(umamiDir, 'public');
      const outDir = path.resolve(__dirname, 'dist');
      if (!existsSync(srcPublic)) return;
      mkdirSync(outDir, { recursive: true });
      const skip = new Set(['openapi.json']);
      for (const entry of readdirSync(srcPublic)) {
        if (skip.has(entry)) continue;
        const from = path.join(srcPublic, entry);
        const to = path.join(outDir, entry);
        if (existsSync(to)) rmSync(to, { recursive: true, force: true });
        cpSync(from, to, { recursive: true });
      }
    },
  };
}

export default {
  plugins: [copyUpstreamPublic()],
  resolve: {
    alias: [
      { find: /^@\//, replacement: `${path.join(umamiDir, 'src')}/` },
      {
        find: /^@umami\/react-zen\/styles\.full\.css$/,
        replacement: path.join(umamiDir, 'node_modules/@umami/react-zen/styles.full.css'),
      },
      { find: /^@umami\/react-zen$/, replacement: path.join(umamiDir, 'node_modules/@umami/react-zen') },
      { find: /^react$/, replacement: path.join(umamiDir, 'node_modules/react') },
      { find: /^react\/jsx-runtime$/, replacement: path.join(umamiDir, 'node_modules/react/jsx-runtime.js') },
      { find: /^react\/jsx-dev-runtime$/, replacement: path.join(umamiDir, 'node_modules/react/jsx-dev-runtime.js') },
      { find: /^react-dom$/, replacement: path.join(umamiDir, 'node_modules/react-dom') },
      { find: /^react-dom\/client$/, replacement: path.join(umamiDir, 'node_modules/react-dom/client.js') },
      {
        find: /^next\/navigation$/,
        replacement: path.resolve(__dirname, 'src/shims/next-navigation.ts'),
      },
      { find: /^next\/link$/, replacement: path.resolve(__dirname, 'src/shims/next-link.tsx') },
      { find: /^next\/script$/, replacement: path.resolve(__dirname, 'src/shims/next-script.tsx') },
      { find: /^flags\/react$/, replacement: path.resolve(__dirname, 'src/shims/flags.ts') },
      { find: /^flags\/next$/, replacement: path.resolve(__dirname, 'src/shims/flags.ts') },
    ],
    modules: [path.resolve(__dirname, 'node_modules'), path.join(umamiDir, 'node_modules'), 'node_modules'],
  },
  define: {
    'process.env.NODE_ENV': JSON.stringify('production'),
    'process.env.apiUrl': JSON.stringify(process.env.API_URL || ''),
    'process.env.basePath': JSON.stringify(process.env.BASE_PATH || ''),
    'process.env.cloudMode': JSON.stringify(process.env.CLOUD_MODE || ''),
    'process.env.cloudUrl': JSON.stringify(process.env.CLOUD_URL || ''),
    'process.env.currentVersion': JSON.stringify('3.5.1'),
    'process.env.defaultCurrency': JSON.stringify(process.env.DEFAULT_CURRENCY || ''),
    'process.env.defaultLocale': JSON.stringify(process.env.DEFAULT_LOCALE || ''),
    'process.env.selfTrack': JSON.stringify(''),
    'process.env.selfRecord': JSON.stringify(''),
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    target: 'es2022',
    sourcemap: false,
  },
};
