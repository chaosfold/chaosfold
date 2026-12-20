import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    proxy: {
      '/api': { target: 'http://127.0.0.1:23653', headers: { origin: 'http://127.0.0.1:23653' } },
      '/auth': { target: 'http://127.0.0.1:23653', headers: { origin: 'http://127.0.0.1:23653' } },
      '/healthz': { target: 'http://127.0.0.1:23653', headers: { origin: 'http://127.0.0.1:23653' } },
    },
  },
  build: {
    outDir: 'dist',
    sourcemap: false,
  },
});
