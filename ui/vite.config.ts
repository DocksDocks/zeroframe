import { resolve } from "node:path"
import tailwindcss from "@tailwindcss/vite"
import react from "@vitejs/plugin-react"
import { defineConfig, type Plugin } from "vite"

/** Everything loads from the app's own folder; nothing inline, nothing remote. */
const CONTENT_SECURITY_POLICY = [
  "default-src 'none'",
  "script-src 'self'",
  "style-src 'self'",
  "img-src 'self' data:",
  "font-src 'self' data:",
  "connect-src 'self'",
  "base-uri 'none'",
  "form-action 'none'",
  "object-src 'none'",
].join("; ")

/**
 * Puts the policy first in <head> of the build only: the dev server injects inline scripts (HMR, React Refresh)
 * that it would block.
 */
function contentSecurityPolicy(): Plugin {
  return {
    name: "zeroframe:content-security-policy",
    apply: "build",
    transformIndexHtml() {
      return [
        {
          tag: "meta",
          attrs: {
            "http-equiv": "Content-Security-Policy",
            content: CONTENT_SECURITY_POLICY,
          },
          injectTo: "head-prepend",
        },
      ]
    },
  }
}

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss(), contentSecurityPolicy()],
  // Relative asset URLs so the build also loads from the WebView2 virtual host folder.
  base: "./",
  server: { port: 5173, strictPort: true },
  build: {
    license: { fileName: "THIRD_PARTY_LICENSES.md" },
    rolldownOptions: {
      output: {
        // React and Effect get their own chunks, keeping the app chunk below Vite's 500 kB warning and giving Effect
        // a stable chunk name instead of inheriting a lazy route's name.
        codeSplitting: {
          groups: [
            {
              name: "react",
              test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/,
            },
            {
              name: "effect",
              test: /node_modules[\\/]effect[\\/]/,
            },
          ],
        },
      },
    },
  },
  resolve: {
    alias: {
      "@": resolve(import.meta.dirname, "./src"),
    },
  },
})
