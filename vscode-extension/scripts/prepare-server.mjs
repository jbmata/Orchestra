import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync } from 'node:fs';

const root = new URL('../../', import.meta.url);
const args = process.platform === 'win32' ? ['+stable-x86_64-pc-windows-gnu'] : [];
execFileSync('cargo', [...args, 'build', '--offline', '-p', 'orchestra-app-server'], { cwd: root, stdio: 'inherit' });
mkdirSync(new URL('../bin/', import.meta.url), { recursive: true });
const name = process.platform === 'win32' ? 'orchestra-server.exe' : 'orchestra-server';
copyFileSync(new URL(`../../target/debug/${name}`, import.meta.url), new URL(`../bin/${name}`, import.meta.url));
if (process.platform === 'win32') {
  copyFileSync(new URL('../../desktop/Install-Provider.ps1', import.meta.url), new URL('../bin/Install-Provider.ps1', import.meta.url));
}
for (const file of ['LICENSE', 'NOTICE']) copyFileSync(new URL(`../../${file}`, import.meta.url), new URL(`../${file}`, import.meta.url));
