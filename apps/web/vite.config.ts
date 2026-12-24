import { fileURLToPath } from 'node:url';
import tailwindcss from '@tailwindcss/vite';
import { tanstackRouter } from '@tanstack/router-plugin/vite';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

// `bun dev` in the repository root passes the server's address on.
const api = `http://127.0.0.1:${(process.env.INVARIANT_ADDR || '127.0.0.1:8080').split(':').pop()}`;
// Vite allows one server per cache folder, so a second copy on another port gets its own.
const port = process.env.INVARIANT_WEB_PORT || '3000';

export default defineConfig({
  cacheDir: port === '3000' ? undefined : `node_modules/.vite-${port}`,
  // The router's plugin comes first: it reads src/routes and gives each page a chunk of its own.
  plugins: [tanstackRouter({ target: 'react', autoCodeSplitting: true }), react(), tailwindcss()],
  resolve: { alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) } },
  server: { port: 3000, proxy: { '/api': api, '/vocab/invariant': api, '/oauth': api, '/.well-known': api, '/mcp': api, '/sparql': api, '/rdf-graph-store': api } },
});
