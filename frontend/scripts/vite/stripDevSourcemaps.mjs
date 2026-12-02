/**
 * Development source maps double every module (original source as base64). On a
 * 1200-file SPA plus icon barrels that is tens of MB of V8 script source,
 * and HMR keeps the old copies. Production builds emit no maps at all (build.sourcemap is
 * left at its default, off), so this only touches the dev server.
 */
export function stripDevSourcemapsPlugin() {
  return {
    name: 'strip-dev-sourcemaps',
    apply: 'serve',
    enforce: 'post',
    transform(code, id) {
      const path = id.split('?')[0]
      if (
        path.endsWith('.css') ||
        path.endsWith('.scss') ||
        path.endsWith('.less')
      ) {
        return null
      }
      return { code, map: null }
    },
  }
}
