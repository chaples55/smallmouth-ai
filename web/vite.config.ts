import { defineConfig } from 'vite';
import solid from 'vite-plugin-solid';

// `npm run dev` proxies /api to a locally running dashboard service (cargo run -p smallmouth-dashboard).
export default defineConfig({
  plugins: [solid()],
  build: { target: 'es2022', outDir: 'dist', sourcemap: false },
  server: { proxy: { '/api': 'http://127.0.0.1:8001' } },
});
