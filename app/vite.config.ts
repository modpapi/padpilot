import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import path from "node:path";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  resolve: { alias: { "@": path.resolve(__dirname, "./src") } },
  server: { port: 1420, strictPort: true },
  build: {
    target: "chrome110",
    rollupOptions: { input: { main: "index.html", player: "player.html" } },
  },
  test: { environment: "node" },
});
