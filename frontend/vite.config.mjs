import { readFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { minify as terserMinify } from 'terser'
import { defineConfig, searchForWorkspaceRoot } from 'vite'
import { backendDevProxyPlugin } from './scripts/vite/backendDevProxy.mjs'
import { BACKEND_TARGET, CSP_NONCE_PLACEHOLDER } from './scripts/vite/constants.mjs'
import { devServerHost } from './scripts/vite/devHost.mjs'
import { documentPlugin } from './scripts/vite/documentPlugin.ts'
import {
  buildBothEnvironments,
  EMBED_ENVIRONMENT,
  embedIconCatalogPlugin,
} from './scripts/vite/embedEnvironment.mjs'
import { precompressPlugin } from './scripts/vite/precompress.mjs'
import { reloadOnOutdatedOptimizeDepPlugin } from './scripts/vite/reloadOnOutdatedOptimizeDep.mjs'
import { siteBrandingStampPlugin } from './scripts/vite/siteBrandingStampPlugin.mjs'
import { spaFallbackPlugin } from './scripts/vite/spaFallback.mjs'
import { stripDevSourcemapsPlugin } from './scripts/vite/stripDevSourcemaps.mjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))

const pkg = JSON.parse(
  readFileSync(path.resolve(__dirname, 'package.json'), 'utf-8'),
)
const APP_VERSION = pkg.version || '0.9.0'

/**
 * 主站（client）和嵌入页（embed）两个环境的打包设置。只有这几处不同：嵌入页以
 * `embed.html` 为入口，把 withIconA11y 当纯函数，不把品牌图标合成整块。
 * @param {boolean} embed
 */
function appBuild(embed) {
  return {
    target: 'es2025',
    rollupOptions: {
      // 嵌入页环境把 withIconA11y 当纯函数：lib/icons 里没用到的品牌图标才摇得掉。
      // 主站入口本来就带着 lib/icons，在源码上标注会让它变大，所以只在这里声明。
      ...(embed
        ? {
            input: path.resolve(__dirname, 'embed.html'),
            treeshake: { manualPureFunctions: ['withIconA11y'] },
          }
        : {}),
      output: {
        codeSplitting: {
          groups: [
            {
              // Claim React before other groups recursively capture their
              // dependencies. A manualChunks name alone lets Motion take
              // jsx-runtime and forces every JSX entry to load Motion.
              name: 'react-vendor',
              priority: 100,
              test: (id) =>
                id.includes('node_modules/react/') ||
                id.includes('node_modules/react-dom/') ||
                id.includes('node_modules/react-router') ||
                id.includes('node_modules/@remix-run') ||
                id.includes('jsx-runtime'),
            },
            {
              // Everything the entry statically needs, as one request.
              // Left to automatic chunking, modules the shell shares with
              // lazy routes became ~60 sub-KB chunks, all modulepreloaded;
              // on the HTTP/1.1 proxy path they queue six at a time and
              // held the entry's first execution back by over a second.
              name: 'app-shell',
              tags: ['$initial'],
              priority: 50,
            },
            {
              name: (id) => {
                // motion-dom / motion-utils are separate packages whose paths
                // also contain node_modules/motion. Merging them into `motion`
                // would make shared helpers a static dep of the 124K chunk and
                // break lazyMotion's dynamic load.
                if (id.includes('node_modules/motion-utils')) {
                  return 'motion-utils'
                }
                if (id.includes('node_modules/motion-dom')) {
                  return 'motion-dom'
                }
                if (id.includes('node_modules/motion')) {
                  return 'motion-vendor'
                }
                // 嵌入页环境不合并图标：合起来就是笔记编辑器要的整套
                // 品牌图标，工具窗口只用到其中几个，也得整块下载。
                if (embed) return
                if (id.includes('node_modules/react-icons/fa6/')) {
                  return 'icons-fa6'
                }
                if (id.includes('node_modules/react-icons/fa/')) {
                  return 'icons-fa'
                }
                if (id.includes('node_modules/react-icons/si/')) {
                  return 'icons-si'
                }
                if (id.includes('node_modules/react-icons')) {
                  return 'icons-base'
                }
              },
            },
          ],
        },
        chunkFileNames: 'assets/[name]-[hash].js',
        entryFileNames: 'assets/[name]-[hash].js',
        assetFileNames: 'assets/[name]-[hash].[ext]',
      },
    },
  }
}

/** How terser minifies what ships: the main bundle (build.terserOptions) and the workers (workerTerserPlugin). */
const TERSER_OPTIONS = {
  compress: {
    // eslint-disable-next-line node/prefer-global/process
    drop_console: process.env.NODE_ENV === 'production',
    drop_debugger: true,
    passes: 2,
  },
}

/**
 * Workers are bundled on their own, and build.minify's terser pass does not reach them (Vite minifies a worker only
 * for build.minify 'oxc', and prints the worker after its own plugins' renderChunk). A worker reaches the main build's
 * bundle as an emitted asset, not a chunk, so this minifies every JavaScript asset there, whatever its name, with the
 * main bundle's options: a worker (the PSD import's, with the rig tools in it) ships no more readable than the main
 * bundle. A JavaScript asset that still reads like source afterwards (more than one line per 2 kB) fails the build.
 */
function workerTerserPlugin() {
  return {
    name: 'myriad:worker-terser',
    apply: 'build',
    async generateBundle(_options, bundle) {
      for (const file of Object.values(bundle)) {
        if (file.type !== 'asset' || !/\.m?js$/.test(file.fileName)) continue
        const source = typeof file.source === 'string' ? file.source : new TextDecoder().decode(file.source)
        // Vite's workers are classic scripts (iife) unless worker.format says es.
        const module = /^\s*(?:import|export)\b/m.test(source)
        const result = await terserMinify(source, { ...TERSER_OPTIONS, module, sourceMap: false })
        if (!result.code) this.error(`${file.fileName}: terser gave nothing back`)
        const lines = result.code.split('\n').length
        if (lines > Math.max(64, result.code.length / 2048)) this.error(`${file.fileName}: ${lines} lines after terser; it would ship unminified`)
        file.source = result.code
      }
    },
  }
}

export default defineConfig(({ command }) => ({
  appType: 'spa',
  envPrefix: 'PUBLIC_',
  cacheDir: path.resolve(__dirname, 'node_modules/.vite', command),
  server: {
    port: 1102,
    // eslint-disable-next-line node/prefer-global/process
    host: devServerHost(process.env),
    // figure/ is a submodule beside frontend/; tests load figure modules by /@fs path.
    // tapp/runtime/ is a workspace package beside frontend/ too; it imports tapp/shared/.
    fs: {
      allow: [
        searchForWorkspaceRoot(__dirname),
        path.resolve(__dirname, '../figure'),
        path.resolve(__dirname, '../tapp/runtime'),
        path.resolve(__dirname, '../tapp/shared'),
      ],
    },
  },
  // eslint-disable-next-line node/prefer-global/process
  preview: { port: 1102, host: devServerHost(process.env) },
  // 产物文档的脚本带 nonce 占位，spa-server 每次请求换成真 nonce 并发 CSP。开发服务器不发 CSP。
  ...(command === 'build' ? { html: { cspNonce: CSP_NONCE_PLACEHOLDER } } : {}),

  define: {
    __APP_VERSION__: JSON.stringify(APP_VERSION),
    // 嵌入页环境里是 true，见 scripts/vite/embedEnvironment.mjs。
    __EMBED_ENTRY__: 'false',
  },
  css: {
    // Inline CSS maps are not needed for dest HMR and inflate the transform cache.
    devSourcemap: false,
  },
  optimizeDeps: {
    // Don't block first-paint on the full crawl. Default true waits for every
    // discovered dep; Agora ESM's ua-parser-js default-import then held
    // react.js forever and the PageLoader never dismissed.
    holdUntilCrawlEnd: false,
    // Mid-session discovery rewrites the dep browserHash. Vite then 504s
    // the old hash with an Outdated Optimize Dep response.
    // Rolldown can also rename `client-*.js` without changing `?v=`;
    // reloadOnOutdatedOptimizeDepPlugin turns that 504 into a full reload.
    noDiscovery: true,
    include: [
      'isomorphic-dompurify',
      'jszip',
      'prismjs',
      'prismjs/components/prism-json',
      'react',
      'react-dom',
      'react-dom/client',
      'react-router-dom',
      // Not on the first-paint graph; still prebundle so mid-session discovery does not 504.
      'ag-psd',
      // lucide 是一个图标一个模块（两千多个）：不预打包时每个文档都要发两千多个请求，
      // 博客页上伴读和创作台两个嵌入页一起加载就超出 Chrome 的上限
      // （net::ERR_INSUFFICIENT_RESOURCES），两个都起不来。
      'lucide-react',
      'motion/react',
      'pinyin-pro',
      // The default SDK entries are self-contained UMD, not browser ESM.
      // Prebundle them to expose exports; excluding them yields undefined
      // createClient / RTM in the browser. Do not use the optional ESM tree.
      'agora-rtc-sdk-ng',
      'agora-rtm',
    ],
    // react-icons barrels are one file per pack (si ≈ 5MB). Prebundling them plus
    // an inline source map was a 13MB script on every page that imports
    // `@lib/icons`. Dest ESM + noDiscovery keeps them out of the shared
    // prebundle hash (no mid-session 504). lucide is prebundled above instead.
    // Agora's optional ESM tree must not enter the Vite prebundle.
    // Stay on the self-contained UMD entries; a failed ESM crawl holds every
    // optimized dep — the PageLoader never dismisses.
    exclude: [
      'react-icons/bs',
      'react-icons/fa',
      'react-icons/fa6',
      'react-icons/lu',
      'react-icons/si',
      '@agora-js/shared',
      '@agora-js/media',
      '@agora-js/report',
      '@agora-js/protocol',
      'ua-parser-js',
      // Shiki's bundle-full does import('shiki/wasm'). Prebundling it lets
      // Vite's module-runner rewrite that specifier to a file path that Node
      // then cannot load under pnpm's isolated layout.
      'shiki',
    ],
  },
  plugins: [
    workerTerserPlugin(),
    react(),
    documentPlugin(),
    tailwindcss(),
    reloadOnOutdatedOptimizeDepPlugin(),
    siteBrandingStampPlugin({
      backendTarget: BACKEND_TARGET,
      frontendRoot: __dirname,
    }),
    backendDevProxyPlugin(),
    spaFallbackPlugin(),
    stripDevSourcemapsPlugin(),
    precompressPlugin(),
    embedIconCatalogPlugin(),
  ],
  resolve: {
    alias: {
      '@': path.resolve(__dirname, './src'),
      '@components': path.resolve(__dirname, './src/components'),
      '@layouts': path.resolve(__dirname, './src/layouts'),
      '@lib': path.resolve(__dirname, './src/lib'),
      '@config': path.resolve(__dirname, './src/config.ts'),
      '@shared': path.resolve(__dirname, '../shared'),
    },
  },
  environments: {
    client: { build: appBuild(false) },
    // 嵌入页只在构建时是独立环境，见 scripts/vite/embedEnvironment.mjs。
    ...(command === 'build'
      ? {
          [EMBED_ENVIRONMENT]: {
            consumer: 'client',
            define: { __EMBED_ENTRY__: 'true' },
            // 和主站写进同一个目录：不清空，public/ 主站已经拷过。
            build: { ...appBuild(true), emptyOutDir: false, copyPublicDir: false },
          },
        }
      : {}),
  },
  builder: { buildApp: buildBothEnvironments },
  build: {
    target: 'es2025',
    cssCodeSplit: true,
    minify: 'terser',
    terserOptions: TERSER_OPTIONS,
    assetsInlineLimit: 4096,
    reportCompressedSize: true,
    chunkSizeWarningLimit: 1000,
  },
}))
