import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const coveragePolicy = JSON.parse(
  fs.readFileSync(path.resolve(__dirname, '../scripts/coverage-policy.json'), 'utf8')
) as {
  web_ui: {
    lines: number;
    statements: number;
    functions: number;
    branches: number;
  };
};

export default defineConfig({
  plugins: [react()],
  test: {
    environment: 'jsdom',
    setupFiles: ['./src/test/setup.ts'],
    globals: false,
    restoreMocks: true,
    clearMocks: true,
    testTimeout: 15000,
    coverage: {
      provider: 'v8',
      reporter: ['text'],
      include: ['src/**/*.{ts,tsx}'],
      exclude: ['src/types.ts', 'src/types/**', 'src/test/**', 'src/**/*.test.{ts,tsx}'],
      all: true,
      thresholds: coveragePolicy.web_ui,
    },
  },
});
