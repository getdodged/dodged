import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    // Test runs (`tests/server.ts`) serve a frozen copy: no watcher, no reload.
    watch: process.env.DODGED_FROZEN_SERVER
      ? null
      : {
          ignored: [
            "**/target/**",
            "**/src-tauri/**",
            "**/crates/**",
            "**/assets/**",
            "**/test-results/**",
          ],
        },
  },
  build: { target: "es2022", sourcemap: false },
});
