import { copyFileSync, mkdirSync } from 'node:fs';

mkdirSync(new URL('../out/ui/', import.meta.url), { recursive: true });
for (const file of ['panel.html', 'panel.css']) {
  copyFileSync(new URL(`../../ui/${file}`, import.meta.url), new URL(`../out/ui/${file}`, import.meta.url));
}
