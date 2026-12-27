import type { RigAssetCompileEvent, RigAssetPreflight } from './compiler'
import type { WithFinePixels } from './finerPicture'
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
interface Given { ownFace?: OwnFaceOptions, finerMasterUrl?: string, signal?: AbortSignal }
/** What the postprocess was given, and does with it. */
let postprocess: (options: Given) => Promise<Report | undefined>
/** What the postprocess says of the head and how heavy its atlas is, given a finer picture. */
let fine: { finePixels?: WithFinePixels['finePixels'], atlas?: number } = {}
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
      prepareRigPsdImport: async (_file: File, options: Given) => {
        given.push({ ...options })
        const ownFace = await postprocess(options)
        const { finePixels, atlas = 0 } = options.finerMasterUrl ? fine : {}
        return {
          source: {},
          atlas: Object.defineProperty(new Blob(), 'size', { value: atlas }),
          analysisReference: new Blob(),
          partCount: 1,
          ...(ownFace && { ownFace }),
          ...(finePixels && { finePixels }),
        }
      },
    }
  }
  return require(path)
}, module, module.exports)
const { preflightRigPsdAsset, preflightFullBodyPsdAsset } = module.exports

interface Call { method: string, path: string, params?: Record<string, unknown>, body?: unknown }

/**
 * The site's API; `offered` and what a start of a drawing is answered with.
 * Its drawings are kept as the server keeps them: by which it is, which try,
 * and the face's own picture. One it has is given again, any other is `paid` for.
 */
function site({ offered = false, finer = () => 'none', paintedFine = false, start = () => {}, preview = () => ({ manifest }) }: {
  offered?: unknown
  /** How the portrait's finer picture stands, by how often it was asked. */
  finer?: (nth: number) => string
  paintedFine?: boolean
  start?: () => unknown
  preview?: (nth: number) => unknown
}) {
  const calls: Call[] = []
  let previews = 0
  let looks = 0
  const kept = new Set<string>()
  const paid: string[] = []
  const drawing = async (body: FormData) => {
    start()
    const face = new Uint8Array(await (body.get('picture') as Blob).arrayBuffer())
    const one = `${String(body.get('drawing'))}:${String(body.get('attempt'))}:${face.join()}`
    if (!kept.has(one) || body.get('again')) paid.push(one)
    kept.add(one)
    return { id: one, state: 'ready' }
  }
  mock.method(apiService, 'get', async (path: string, options?: { params?: Record<string, unknown> }) => {
    calls.push({ method: 'get', path, params: options?.params })
    if (path.endsWith('/own-face')) return { offered }
    if (path.endsWith('/picture')) return new Blob([new Uint8Array([2])])
    if (path.endsWith('/finer-picture')) return new Blob([new Uint8Array([4, 5])])
    return {}
  })
  mock.method(apiService, 'post', async (path: string, body: unknown, options?: { params?: Record<string, unknown> }) => {
    calls.push({ method: 'post', path, params: options?.params, body })
    if (path.endsWith('/finer-picture')) return { state: finer(++looks), ...(paintedFine && { paintedFine }) }
    return path.endsWith('/own-face/drawings') ? drawing(body as FormData) : preview(++previews)
  })
  return { paid, asked: (part: string) => calls.filter(({ path }) => path.includes(part)) }
}

afterEach(() => {
  mock.restoreAll()
  mock.timers.reset()
  fine = {}
  given.length = 0
})

const psd = new File([new Uint8Array([1])], 'bust.psd')
function request(drawing: string, face: number): OwnFaceDrawRequest {
  return { drawing, picture: new Blob([new Uint8Array([face])]), prompt: 'draw it', attempt: 1, signal: new AbortController().signal }
}
/**
 * The postprocess drawing both, each that does not come being a drawing there
 * is not. `face`: the picture of the face it hands over, by whether it has a finer one.
 */
function drawsBoth(report: Report, face: (fine: boolean) => number = () => 1) {
  return async ({ ownFace, finerMasterUrl }: Given) => {
    if (!ownFace) return undefined
    const picture = face(finerMasterUrl !== undefined)
    await Promise.all(['smileAh', 'ee'].map((drawing) => ownFace.draw(request(drawing, picture)).catch(() => null)))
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

/** A bust's import as a split's (`make`) or an uploaded PSD's. */
function bust({ make = false, portrait = '/media/master.png', signal, onStage, redraw }: {
  make?: boolean
  portrait?: string
  signal?: AbortSignal
  onStage?: (event: RigAssetCompileEvent) => void
  redraw?: readonly string[]
} = {}) {
  return preflightRigPsdAsset(psd, portrait, onStage, 'print', signal, undefined, undefined, redraw, make)
}
const previews = (server: ReturnType<typeof site>) => server.asked('/import/preview').length
const tick = () => new Promise((resolve) => setImmediate(resolve))
const finerGiven = () => given.map(({ finerMasterUrl }) => finerMasterUrl)
const noFace = async () => undefined

test('the enlarged portrait is handed to the postprocess as an address of the page, and let go after', async () => {
  const server = site({ finer: () => 'ready' })
  let read: Promise<ArrayBuffer> | undefined
  postprocess = async ({ finerMasterUrl }) => {
    read = fetch(finerMasterUrl!).then((response) => response.arrayBuffer())
    await read
    return undefined
  }
  fine = { finePixels: { density: 2 } }
  const preflight = await bust()
  assert.deepEqual(new Uint8Array(await read!), new Uint8Array([4, 5]))
  assert.equal((preflight.prepared as WithFinePixels).finePixels?.density, 2)
  const portrait = { sourceMasterAssetId: '/media/master.png', sourceGenerationFingerprint: 'print' }
  assert.deepEqual(server.asked('/finer-picture').map(({ method, params, body }) => [method, params ?? body]), [
    ['post', { ...portrait, make: false }],
    ['get', portrait],
  ])
  await assert.rejects(fetch(String(finerGiven()[0])), 'the address is let go')
})

test('a portrait fine enough is its own finer picture; without one the postprocess is given none', async () => {
  postprocess = noFace
  site({ finer: () => 'original' })
  await bust()
  assert.deepEqual(finerGiven(), ['/media/master.png'])
  for (const finer of [() => 'none', () => 'making', () => { throw new ApiError('No such route', 404) }]) {
    given.length = 0
    mock.restoreAll()
    const server = site({ finer })
    await bust()
    assert.ok(!('finerMasterUrl' in given[0]), 'not even said to be left out')
    assert.equal(server.asked('/finer-picture').length, 1, 'an uploaded PSD does not wait')
  }
})

test('a split has the portrait enlarged and waits for it, up to a minute and a half', async () => {
  postprocess = noFace
  for (const [ready, looks] of [[4, 4], [Infinity, 31]] as const) {
    const portrait = `/media/waited-${ready}.png`
    given.length = 0
    mock.timers.enable({ apis: ['setTimeout', 'Date'] })
    let now = 0
    mock.method(performance, 'now', () => now)
    const events: RigAssetCompileEvent[] = []
    const server = site({ finer: (nth) => nth < ready ? 'making' : 'ready' })
    const making = bust({ make: true, portrait, onStage: (event) => events.push(event) })
    for (let turn = 0; turn < 40; turn++) {
      for (let turn = 0; turn < 20; turn++) await tick()
      now += 3000
      mock.timers.tick(3000)
    }
    await making
    const asked = server.asked('/finer-picture').filter(({ method }) => method === 'post')
    assert.equal(asked.length, looks)
    assert.deepEqual(asked.map(({ body }) => (body as { make: boolean }).make), [true, ...Array.from({ length: looks - 1 }, () => false)], 'begun once')
    assert.equal('finerMasterUrl' in given[0], ready === 4)
    assert.ok(events.some(({ drawing }) => drawing === 'finer-picture'), 'it is said')

    // Imported again soon after, one waited for in vain is not waited for: only asked after, and used if it is there.
    if (ready === Infinity) {
      given.length = 0
      now += 5 * 60_000
      await bust({ make: true, portrait })
      assert.equal(server.asked('/finer-picture').length, looks + 1)
      assert.ok(!('finerMasterUrl' in given[0]))
      now += 6 * 60_000
      const later = bust({ make: true, portrait, onStage: () => {} })
      for (let turn = 0; turn < 20; turn++) await tick()
      now += 90_000
      mock.timers.tick(3000)
      await later
      assert.equal(server.asked('/finer-picture').length, looks + 3, 'later it is waited for again')
    }
    mock.restoreAll()
    mock.timers.reset()
  }
})

test('cancelled while the portrait is enlarged, the import ends', async () => {
  const cancel = new AbortController()
  site({ finer: () => 'making' })
  postprocess = noFace
  const making = bust({ make: true, signal: cancel.signal, onStage: ({ drawing }) => { if (drawing) setImmediate(() => cancel.abort()) } })
  await assert.rejects(making, { name: 'AbortError' })
  assert.equal(given.length, 0)
})

test('a figure that does not come of the finer picture is made as it always was', async () => {
  // The postprocess fails with it: out of memory, say.
  postprocess = async ({ finerMasterUrl }) => {
    if (finerMasterUrl) throw new Error('out of memory')
    return undefined
  }
  const failed = site({ finer: () => 'original' })
  assert.equal((await bust()).partCount, 1)
  assert.deepEqual(finerGiven(), ['/media/master.png', undefined])
  assert.equal(failed.asked('/import/preview').length, 1)

  // Too heavy to store: known before the preview is paid for.
  mock.restoreAll()
  given.length = 0
  postprocess = noFace
  fine = { finePixels: { density: 2 }, atlas: 21 * 1024 * 1024 }
  const heavy = site({ finer: () => 'original' })
  await bust()
  assert.deepEqual(finerGiven(), ['/media/master.png', undefined])
  assert.equal(heavy.asked('/import/preview').length, 1)

  // Refused by the server.
  mock.restoreAll()
  given.length = 0
  fine = { finePixels: { density: 2 } }
  const refuse = (status: number) => (nth: number) => {
    if (nth === 1) throw new ApiError('Rig compilation failed', status)
    return { manifest }
  }
  site({ finer: () => 'original', preview: refuse(400) })
  await bust()
  assert.deepEqual(finerGiven(), ['/media/master.png', undefined])
})

test('a figure not made fine, or a request that failed, is not made twice', async () => {
  postprocess = noFace
  for (const [density, status] of [[1, 400], [2, 503]] as const) {
    given.length = 0
    mock.restoreAll()
    fine = { finePixels: { density } }
    site({ finer: () => 'original', preview: () => { throw new ApiError('no', status) } })
    await assert.rejects(bust(), { status })
    assert.equal(given.length, 1)
  }
})

test('a face the server has drawn for is not paid for again when the figure is made without the finer picture', async () => {
  fine = { finePixels: { density: 2 }, atlas: 21 * 1024 * 1024 }
  // Too heavy: made again, hers kept. The drawing asked for anew is made anew once.
  const same = site({ offered: true, finer: () => 'original' })
  postprocess = drawsBoth(both)
  await bust()
  assert.deepEqual(same.paid, ['smileAh:1:1', 'ee:1:1'])
  assert.deepEqual(told(await bust({ redraw: ['ee'] })), both)
  assert.deepEqual(same.paid, ['smileAh:1:1', 'ee:1:1', 'ee:1:1'])

  // It is the picture that says which face it is: another one of the same face is another drawing.
  mock.restoreAll()
  const other = site({ offered: true, finer: () => 'original' })
  postprocess = drawsBoth(both, (fine) => fine ? 2 : 1)
  await bust()
  assert.deepEqual(other.paid, ['smileAh:1:2', 'ee:1:2', 'smileAh:1:1', 'ee:1:1'])
})

test('a figure is previewed twice at most, the second time as it always was', async () => {
  const refused = () => { throw new ApiError('Rig compilation failed', 400) }
  const once = (nth: number) => nth === 1 ? refused() : { manifest }
  fine = { finePixels: { density: 2 } }
  postprocess = drawsBoth(both)
  const server = site({ offered: true, finer: () => 'original', preview: once })
  assert.deepEqual(told(await bust()), { eyes: false, mouth: false, asked: 2, limited: false })
  assert.deepEqual(given.map((options) => ['finerMasterUrl' in options, 'ownFace' in options]), [[true, true], [false, false]])
  assert.equal(previews(server), 2)

  // Refused as it always was, it is refused.
  mock.restoreAll()
  given.length = 0
  const never = site({ offered: true, finer: () => 'original', preview: refused })
  await assert.rejects(bust(), { status: 400 })
  assert.equal(previews(never), 2)

  // What fails on the page is not previewed: the finer picture goes first, then hers, and one preview is paid for.
  mock.restoreAll()
  given.length = 0
  fine = { finePixels: { density: 2 }, atlas: 21 * 1024 * 1024 }
  const heavy = site({ offered: true, finer: () => 'original', preview: once })
  assert.deepEqual(told(await bust()), { eyes: false, mouth: false, asked: 2, limited: false })
  assert.deepEqual(given.map((options) => ['finerMasterUrl' in options, 'ownFace' in options]), [[true, true], [false, true], [false, false]])
  assert.equal(previews(heavy), 2)
})

test('a head painted over on a fine figure is told of when the new one is not fine', async () => {
  postprocess = noFace
  const lost = (preflight: RigAssetPreflight) => (preflight.prepared as WithFinePixels).losesPainting
  site({ paintedFine: true })
  assert.equal(lost(await bust()), true, 'there is no finer picture')
  mock.restoreAll()
  site({ finer: () => 'original', paintedFine: true })
  fine = { finePixels: { density: 1, reason: 'no room' } }
  assert.equal(lost(await bust()), true, 'the postprocess could not use it')
  fine = { finePixels: { density: 2 } }
  assert.equal(lost(await bust()), undefined)
  mock.restoreAll()
  site({})
  assert.equal(lost(await bust()), undefined, 'nothing was painted')
})

test('the finer picture is let go when the import ends before it is used', async () => {
  const cancel = new AbortController()
  const released: string[] = []
  const revoke = URL.revokeObjectURL.bind(URL)
  mock.method(URL, 'revokeObjectURL', (url: string) => {
    released.push(url)
    revoke(url)
  })
  site({ finer: () => 'ready' })
  const get = apiService.get.bind(apiService)
  mock.method(apiService, 'get', async (path: string, options?: object) => {
    // Asked for at the same time; the picture still comes.
    if (path.endsWith('/own-face')) cancel.abort()
    return get(path, options)
  })
  postprocess = noFace
  await assert.rejects(bust({ signal: cancel.signal }), { name: 'AbortError' })
  for (let turn = 0; turn < 20; turn++) await tick()
  assert.equal(given.length, 0)
  assert.equal(released.length, 1)
})

test('a standing figure is given no finer picture, and none is asked for', async () => {
  const server = site({ finer: () => 'ready' })
  postprocess = noFace
  await preflightFullBodyPsdAsset('outfit', psd, 'master')
  assert.ok(!('finerMasterUrl' in given[0]))
  assert.equal(server.asked('/finer-picture').length, 0)
})
