import type { RigAssetCompileEvent, RigAssetPreflight } from './compiler'
import type { OwnFaceDrawRequest, OwnFaceOptions, WithOwnFace } from './ownFace'
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { afterEach, mock, test } from 'node:test'
import { compileFunction } from 'node:vm'
import { ANIME25D_PLAYBACK_VERSIONS_READ } from '@myriad-you/figure-player'
import * as services from '../../../services/api'

/**
 * A bust's import as the workbench calls it, down to the asset postprocess
 * (`prepareRigPsdImport`, stood in for here) and the site's API (`apiService`):
 * that her own eyes and mouth are asked about, drawn through the server, and
 * what went in is told.
 */
const { apiService, ApiError } = services
const require = createRequire(import.meta.url)
const { build } = createRequire(import.meta.resolve('tsx/package.json'))('esbuild')

const vertex = (x: number, y: number) => ({ position: { x, y }, uv: { x, y }, joints: [0, 0, 0, 0], weights: [1, 0, 0, 0] })
/** What the server compiles any of them to. */
const manifest = {
  schemaVersion: 1,
  quality: 'layered-2d',
  canvas: { width: 1, height: 1 },
  textures: [{ id: 'atlas', url: '/atlas.png', width: 512, height: 512 }],
  bones: [{ id: 'root', parent: null, pivot: { x: 0.5, y: 0.8 } }],
  parts: [{ id: 'face', textureId: 'atlas', zIndex: 1, opacity: 1, vertices: [vertex(0, 0), vertex(1, 0), vertex(0, 1)], indices: [0, 1, 2] }],
}

type Report = NonNullable<WithOwnFace['ownFace']>
/** What the postprocess was given, and does with it. */
let postprocess: (options: { ownFace?: OwnFaceOptions, signal?: AbortSignal }) => Promise<Report | undefined>
const given: Array<Record<string, unknown>> = []

const bundle = await build({
  entryPoints: [new URL('./pipeline.ts', import.meta.url).pathname],
  bundle: true,
  write: false,
  platform: 'node',
  format: 'cjs',
  packages: 'external',
  define: { 'import.meta.env': '{}' },
  plugins: [{
    name: 'boundaries',
    setup(builder: { onResolve: (options: { filter: RegExp }, resolve: (args: { path: string }) => { path: string, external: boolean }) => void }) {
      builder.onResolve({ filter: /services\/api$/ }, () => ({ path: 'services/api', external: true }))
    },
  }],
})
const module = { exports: {} as typeof import('./pipeline') }
compileFunction(bundle.outputFiles[0].text, ['require', 'module', 'exports'])((path: string) => {
  if (path === 'services/api') return services
  if (path === '@myriad/figure/rig') {
    return {
      ...require(path),
      // The rig tools are the closed figure's; what they say is not looked at here.
      diagnoseRig: () => ({ score: 1, issues: [] }),
      prepareRigPsdImport: async (_file: File, options: { ownFace?: OwnFaceOptions, signal?: AbortSignal }) => {
        given.push(options as Record<string, unknown>)
        const ownFace = await postprocess(options)
        return { source: {}, atlas: new Blob(), analysisReference: new Blob(), partCount: 1, ...(ownFace && { ownFace }) }
      },
    }
  }
  return require(path)
}, module, module.exports)
const { preflightRigPsdAsset } = module.exports

interface Call { method: string, path: string, params?: Record<string, unknown>, body?: unknown }

/** The site's API; `offered` and what a start of a drawing is answered with. */
function site({ offered, start = () => ({ id: 'a1', state: 'ready' }), preview = () => ({ manifest }) }: {
  offered: unknown
  start?: () => unknown
  preview?: (nth: number) => unknown
}) {
  const calls: Call[] = []
  let previews = 0
  mock.method(apiService, 'get', async (path: string, options?: { params?: Record<string, unknown> }) => {
    calls.push({ method: 'get', path, params: options?.params })
    if (path.endsWith('/own-face')) return { offered }
    if (path.endsWith('/picture')) return new Blob([new Uint8Array([2])])
    return {}
  })
  mock.method(apiService, 'post', async (path: string, body: unknown, options?: { params?: Record<string, unknown> }) => {
    calls.push({ method: 'post', path, params: options?.params, body })
    return path.endsWith('/own-face/drawings') ? start() : preview(++previews)
  })
  return { asked: (part: string) => calls.filter(({ path }) => path.includes(part)) }
}

afterEach(() => {
  mock.restoreAll()
  given.length = 0
})

const psd = new File([new Uint8Array([1])], 'bust.psd')
function request(drawing: string): OwnFaceDrawRequest {
  return { drawing, picture: new Blob([new Uint8Array([1])]), prompt: 'draw it', attempt: 1, signal: new AbortController().signal }
}
/** The postprocess drawing both, each that does not come being a drawing there is not. */
function drawsBoth(report: Report) {
  return async ({ ownFace }: { ownFace?: OwnFaceOptions }) => {
  if (!ownFace) return undefined
  await Promise.all(['smileAh', 'ee'].map((drawing) => ownFace.draw(request(drawing)).catch(() => null)))
  return report
}
}
const both: Report = { eyes: true, mouth: true, asked: 2 }
const told = (preflight: RigAssetPreflight) => (preflight.prepared as WithOwnFace).ownFace

test('where the server offers none the postprocess is given none, and nothing is drawn', async () => {
  for (const offered of [false, undefined]) {
    const server = site({ offered })
    postprocess = drawsBoth(both)
    const preflight = await preflightRigPsdAsset(psd, 'master')
    assert.equal(server.asked('/own-face').length, 1, 'the server is asked first')
    assert.ok(!('ownFace' in given.at(-1)!), 'not even said to be left out')
    assert.equal(told(preflight), undefined)
    mock.restoreAll()
  }
})

test('offered, the postprocess draws through the server, for the player this page has, and what went in is told', async () => {
  const server = site({ offered: true })
  const events: RigAssetCompileEvent[] = []
  postprocess = drawsBoth(both)
  const preflight = await preflightRigPsdAsset(psd, 'master', (event) => events.push(event))
  const reads = ANIME25D_PLAYBACK_VERSIONS_READ.join(',')
  assert.deepEqual(server.asked('/own-face')[0].params, { reads })
  const starts = server.asked('/own-face/drawings').filter(({ method }) => method === 'post')
  assert.deepEqual(starts.map(({ body }) => (body as FormData).get('drawing')), ['smileAh', 'ee'])
  for (const { params, body } of starts) {
    assert.deepEqual(params, { reads })
    assert.equal((body as FormData).get('again'), null, 'none is asked for anew')
  }
  assert.deepEqual(told(preflight), both)
  assert.ok(events.some(({ drawing }) => drawing === 'own-face'))
})

test('drawings the owner asked for anew are, and only those', async () => {
  const server = site({ offered: true })
  postprocess = drawsBoth(both)
  await preflightRigPsdAsset(psd, 'master', undefined, undefined, undefined, undefined, undefined, ['ee'])
  const starts = server.asked('/own-face/drawings').filter(({ method }) => method === 'post')
  assert.deepEqual(starts.map(({ body }) => [(body as FormData).get('drawing'), (body as FormData).get('again')]), [['smileAh', null], ['ee', '1']])
})

test('the day\'s limit reached is told beside the figure, which goes on without', async () => {
  const none: Report = { eyes: false, mouth: false, asked: 2 }
  postprocess = drawsBoth(none)
  site({ offered: true, start: () => { throw new ApiError('No more', 429, 'own_face_daily_limit') } })
  assert.deepEqual(told(await preflightRigPsdAsset(psd, 'master')), { ...none, limited: true })
  mock.restoreAll()
  // Any other refusal is not that.
  site({ offered: true, start: () => { throw new ApiError('Busy', 429, 'own_face_busy') } })
  assert.deepEqual(told(await preflightRigPsdAsset(psd, 'master')), none)
})

test('a package with hers that the server refuses is made without them, and that is told', async () => {
  postprocess = drawsBoth(both)
  const server = site({
    offered: true,
    preview: (nth) => {
      if (nth === 1) throw new ApiError('Rig compilation failed', 400)
      return { manifest }
    },
  })
  const preflight = await preflightRigPsdAsset(psd, 'master')
  assert.deepEqual(given.map((options) => 'ownFace' in options), [true, false])
  assert.equal(server.asked('/import/preview').length, 2)
  assert.deepEqual(told(preflight), { eyes: false, mouth: false, asked: 2, limited: false })
})
