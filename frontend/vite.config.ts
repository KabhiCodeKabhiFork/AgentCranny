import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// In dev, proxy API calls to the Rust gateway so the dashboard runs on Vite's port.
const target = process.env.AGENTCRANNY_URL ?? "http://127.0.0.1:8787";

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    host: "127.0.0.1",
    port: 5173,
    proxy: { "/v1": target, "/health": target, "/openapi.json": target },
  },
});
