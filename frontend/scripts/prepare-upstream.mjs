import { existsSync } from 'node:fs';
import { execSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const frontendDir = path.resolve(__dirname, '..');
const localVendor = path.resolve(frontendDir, '../../vendor/umami');
const localClone = path.resolve(frontendDir, '.umami-upstream');
const target = process.env.UMAMI_DIR || (existsSync(path.join(localVendor, 'src')) ? localVendor : localClone);

if (!existsSync(path.join(target, 'src'))) {
  console.log(`Cloning Umami v3.5.1 UI sources into ${localClone}...`);
  execSync(
    `git clone --depth 1 --branch v3.5.1 https://github.com/umami-software/umami.git "${localClone}"`,
    { stdio: 'inherit' },
  );
} else {
  console.log(`Using Umami UI sources at ${target}`);
}
