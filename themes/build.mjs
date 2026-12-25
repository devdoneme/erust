// Makes assets/theme.css of every theme that has a src/theme.css, or of the
// themes named: npm run build -- default. Shops do not need Node; the result
// is part of the theme.
import { spawnSync, spawn } from 'node:child_process';
import { copyFileSync, existsSync, readdirSync } from 'node:fs';

process.chdir(import.meta.dirname);
const watch = process.argv.includes('--watch');
const named = process.argv.slice(2).filter((a) => !a.startsWith('--'));
const all = readdirSync('.').filter((name) => existsSync(`${name}/src/theme.css`));
for (const name of named.length ? named : all) {
    if (!all.includes(name)) throw new Error(`${name} has no src/theme.css`);
    const args = ['node_modules/@tailwindcss/cli/dist/index.mjs', '-i', `${name}/src/theme.css`, '-o', `${name}/assets/theme.css`, '--minify'];
    if (watch) spawn(process.execPath, [...args, '--watch'], { stdio: 'inherit' });
    else if (spawnSync(process.execPath, args, { stdio: 'inherit' }).status !== 0) process.exit(1);
}
copyFileSync('node_modules/alpinejs/dist/cdn.min.js', 'default/assets/alpine.js');
