import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import { fileURLToPath } from 'node:url';
import { readdirSync, readFileSync, writeFileSync, existsSync, rmSync, mkdirSync } from 'node:fs';
import { join, dirname } from 'node:path';

const API_TARGET = process.env.DATACIAN_API ?? 'http://127.0.0.1:8787';

// Every build gets its own asset token so an asset URL is never reused. Content
// hashes alone are not enough: a file whose bytes did not change (e.g. the CSS
// across a rename build) keeps its old URL, so any cached miss on that URL from
// an earlier transient 404 sticks around forever. The token is deterministic
// enough to be greppable in the emitted index.html.
const BUILD_ID = Date.now().toString(36);

const ASSET_REF = /[A-Za-z0-9][A-Za-z0-9_.-]*\.(?:js|css|map)/g;

/**
 * Keeps the asset folder bounded without breaking tabs that are still open on
 * the previous build: after a successful build, retain every file reachable
 * from the current or the previous index.html, delete the rest.
 */
function pruneStaleAssets() {
  const outDir = 'dist';
  const assetsDir = join(outDir, 'assets');
  const currentIndex = join(outDir, 'index.html');
  // Kept outside dist so the served folder only ever contains build output.
  const previousIndex = join('node_modules', '.cache', 'datacian', 'prev-index.html');

  return {
    name: 'datacian-prune-stale-assets',
    apply: 'build' as const,
    writeBundle() {
      if (!existsSync(assetsDir)) return;

      const onDisk = new Set(readdirSync(assetsDir));
      const keep = new Set<string>();

      const queue: string[] = [];
      for (const html of [currentIndex, previousIndex]) {
        if (!existsSync(html)) continue;
        for (const match of readFileSync(html, 'utf8').matchAll(ASSET_REF)) {
          const name = match[0];
          if (onDisk.has(name) && !keep.has(name)) {
            keep.add(name);
            queue.push(name);
          }
        }
      }

      // Follow references inside kept JS (dynamic imports, `new URL(...)` assets).
      while (queue.length > 0) {
        const name = queue.pop()!;
        if (!name.endsWith('.js')) continue;
        for (const match of readFileSync(join(assetsDir, name), 'utf8').matchAll(ASSET_REF)) {
          const ref = match[0];
          if (onDisk.has(ref) && !keep.has(ref)) {
            keep.add(ref);
            queue.push(ref);
          }
        }
      }

      for (const name of onDisk) {
        if (!keep.has(name)) rmSync(join(assetsDir, name), { force: true });
      }

      if (existsSync(currentIndex)) {
        mkdirSync(dirname(previousIndex), { recursive: true });
        writeFileSync(previousIndex, readFileSync(currentIndex));
      }
    },
  };
}

export default defineConfig({
  // Relative base so the emitted index.html resolves its assets from whatever
  // path prefix the preview host mounts the bundle under (e.g. /preview/dist/).
  base: './',
  plugins: [react(), pruneStaleAssets()],
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
    },
  },
  server: {
    host: '127.0.0.1',
    port: 5173,
    strictPort: false,
    proxy: {
      '/api': {
        target: API_TARGET,
        changeOrigin: true,
      },
    },
  },
  build: {
    outDir: 'dist',
    // Keep prior output in place while a build is in flight: the preview host
    // serves dist/index.html directly, and wiping the folder first leaves open
    // tabs requesting asset names that no longer exist (404 storms).
    emptyOutDir: false,
    target: 'es2020',
    chunkSizeWarningLimit: 900,
    rollupOptions: {
      output: {
        // Build-scoped names: content hash for cache identity, build token so a
        // URL is never reused between builds.
        entryFileNames: `assets/app-[hash]-${BUILD_ID}.js`,
        chunkFileNames: `assets/[name]-[hash]-${BUILD_ID}.js`,
        assetFileNames: `assets/[name]-[hash]-${BUILD_ID}[extname]`,
      },
    },
  },
});
