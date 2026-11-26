import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';

const root = new URL('../../', import.meta.url);
const args = process.platform === 'win32' ? ['+stable-x86_64-pc-windows-gnu'] : [];
const definitions = execFileSync('cargo', [...args, 'run', '--offline', '--quiet', '-p', 'orchestra-protocol', '--example', 'export_types'], { cwd: root, encoding: 'utf8' });
writeFileSync(new URL('../../ui/src/protocol.ts', import.meta.url), definitions);
