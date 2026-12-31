import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [react()],
  // WebKitGTK 2.4x and Safari 16.4 are the oldest that Tauri 2 meets here.
  build: { target: "safari16.4", assetsInlineLimit: 0, modulePreload: { polyfill: false } },
  test: {
    environment: "jsdom",
    setupFiles: ["src/test/setup.ts"],
    maxWorkers: 2,
    // The colours are read from the style sheet.
    css: true,
  },
});
