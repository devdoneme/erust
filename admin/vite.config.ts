import { defineConfig, type Plugin } from 'vite';
import react from '@vitejs/plugin-react';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { gzipSync } from 'node:zlib';

/** A .gz beside each file, which the server sends to browsers that take it. */
function gzip(): Plugin {
    return {
        name: 'gzip',
        apply: 'build',
        // From the written files: Vite still changes the code before that.
        writeBundle({ dir }, files) {
            for (const name of Object.keys(files)) {
                if (!/\.(js|css)$/.test(name)) continue;
                writeFileSync(join(dir!, `${name}.gz`), gzipSync(readFileSync(join(dir!, name)), { level: 9 }));
            }
        },
    };
}

export default defineConfig(({ command }) => ({
    plugins: [react(), gzip()],
    base: command === 'build' ? '/assets/admin/' : '/admin/',
    build: { outDir: '../public/assets/admin', emptyOutDir: true, assetsDir: '.', chunkSizeWarningLimit: 3000 },
    // `npm run dev` with erust itself running: sign in at /admin/login first.
    server: {
        proxy: Object.fromEntries(['/admin/api', '/admin/login', '/pos'].map((path) => [path, process.env.ERUST_URL ?? 'http://localhost:34187'])),
    },
}));
