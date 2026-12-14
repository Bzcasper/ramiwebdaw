import { execSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";
import solid from "vite-plugin-solid";

// Splash version line: the app version from tauri.conf.json plus the
// build number (commit count) and short hash. Without git (a source
// zip) the build number reads "dev".
const git = (args: string): string => {
  try {
    return execSync(`git ${args}`, { encoding: "utf8" }).trim();
  } catch {
    return "dev";
  }
};
const version = (
  JSON.parse(
    readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"),
  ) as { version?: string }
).version ?? "0.0.0";
const buildInfo = `v${version} · build ${git("rev-list --count HEAD")} (${git("rev-parse --short HEAD")})`;

export default defineConfig({
  plugins: [
    solid(),
    {
      name: "build-info",
      transformIndexHtml: (html) => html.replace("%BUILD_INFO%", buildInfo),
    },
  ],
  // Use lucide's compiled ESM build so Vite can pre-bundle it: its "solid" source
  // export is ~2100 dev requests, and a page reload then fails in Chrome
  // (ERR_INSUFFICIENT_RESOURCES) before the app mounts.
  resolve: {
    alias: [
      {
        find: /^lucide-solid$/,
        replacement: fileURLToPath(
          new URL("node_modules/lucide-solid/dist/esm/lucide-solid.mjs", import.meta.url),
        ),
      },
    ],
  },
  optimizeDeps: { include: ["lucide-solid"] },
});
