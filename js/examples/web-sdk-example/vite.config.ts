import { defineConfig } from 'vite'

export default defineConfig({
  optimizeDeps: { exclude: ['@fedimint/web-sdk'] },
})
