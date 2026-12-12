import { defineConfig } from "vite";
import { viteSingleFile } from "vite-plugin-singlefile";

// `bun run dev`  -> HMR frontend on :5173, talking to the Rust server on :5251 via proxy
// `bun run build` -> dist/index.html (one self-contained file, d3 bundled) that the Rust binary embeds
const RS = process.env.PROC_TREEMAP_RS ?? "127.0.0.1:5251";
export default defineConfig({
  base: "./",
  plugins: [viteSingleFile()],
  server: { proxy: { "/ws": { target: `ws://${RS}`, ws: true }, "/data.json": `http://${RS}` } },
});
