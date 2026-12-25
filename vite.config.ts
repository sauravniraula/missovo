import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const flag = process.argv.indexOf("--port");
const port = Number(flag > 0 ? process.argv[flag + 1] : (process.env.OPENTELEX_PORT ?? 1420));

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  // Several dev servers can run side by side without sharing a dependency cache.
  cacheDir: `node_modules/.vite-${port}`,
  server: {
    port,
    strictPort: true,
    // Edits must not reload a page in the middle of a test.
    hmr: process.env.OPENTELEX_TEST ? false : undefined,
    watch: { ignored: ["**/src-tauri/**", "**/crates/**", "**/target/**", "**/tests/**", "**/dist/**"] },
  },
  optimizeDeps: {
    include: [
      "react", "react-dom/client", "react/jsx-runtime", "react/jsx-dev-runtime", "zustand", "lucide-react",
      "@tanstack/react-virtual", "@tauri-apps/api/core", "@tauri-apps/api/event", "@tauri-apps/api/path",
      "@tauri-apps/plugin-dialog", "@tauri-apps/plugin-opener",
    ],
  },
  build: { target: ["es2022", "safari16"], outDir: "dist" },
});
