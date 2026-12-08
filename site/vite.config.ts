import { defineConfig } from "vite";
import viteReact from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

export default defineConfig({
  resolve: { tsconfigPaths: true },
  server: {
    port: 4321,
  },
  preview: {
    port: 4321,
  },
  plugins: [tailwindcss(), viteReact()],
});
