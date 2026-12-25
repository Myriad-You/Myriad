import type { RigAssetCompileEvent } from './compiler'
import type { OwnFaceOptions, WithOwnFace } from './ownFace'
import assert from 'node:assert/strict'
import test from 'node:test'
import { apiService } from '../../../services/api'
import { drawOwnFace, siteOwnFace, stuckOwnFace, withOrWithoutOwnFace } from './ownFace'

const picture = new Blob([new Uint8Array([1])], { type: 'image/png' })
const drawn = new Blob([new Uint8Array([2])], { type: 'image/png' })

interface Call { method: 'get' | 'post' | 'delete', path: string, params?: Record<string, unknown> }

/** The site's API answering `own-face` as `answer` says; every call it gets, in order. */
function api(t: { after: (done: () => void) => void }, answer: (call: Call) => unknown): Call[] {
  const calls: Call[] = []
  const { get, post, delete: remove } = apiService
  t.after(() => Object.assign(apiService, { get, post, delete: remove }))
  const take = async (call: Call) => {
    calls.push(call)
    return answer(call)
  }
  Object.assign(apiService, {
    get: (path: string, options?: { params?: Record<string, unknown> }) => take({ method: 'get', path, params: options?.params }),
    post: (path: string, _body: unknown, options?: { params?: Record<string, unknown> }) => take({ method: 'post', path, params: options?.params }),
    delete: (path: string) => take({ method: 'delete', path }),
  })
  return calls
}

function request(signal = new AbortController().signal) {
  return { drawing: 'smileAh', picture, prompt: 'draw it', attempt: 1 as const, signal }
}

test('nothing is drawn where the server offers nothing, or does not answer', async (t) => {
  const calls = api(t, () => ({ offered: false }))
  assert.equal(await siteOwnFace(), undefined)
  // The player this page plays with is said, for the server to decide by.
  assert.deepEqual(calls.map(({ method, path }) => `${method} ${path}`), ['get /merope/rig/own-face'])
  assert.match(String(calls[0]?.params?.reads), /^7,8,9/u)
  api(t, () => { throw new Error('404') })
  assert.equal(await siteOwnFace(), undefined)
  api(t, () => ({ offered: true }))
  assert.equal(typeof (await siteOwnFace())?.draw, 'function')
})

test('a drawing is asked for once, waited for, and fetched', async (t) => {
  const standings = ['drawing', 'drawing', 'ready']
  const calls = api(t, ({ method, path }) => {
    if (method === 'post') return { id: 'a1', state: 'drawing' }
    return path.endsWith('/picture') ? drawn : { state: standings.shift() }
  })
  assert.equal(await drawOwnFace(request(), false, 1), drawn)
  assert.equal(calls.filter(({ method }) => method === 'post').length, 1)
  // One the server has already is not waited for.
  const again = api(t, ({ method }) => method === 'post' ? { id: 'a1', state: 'ready' } : drawn)
  assert.equal(await drawOwnFace(request(), false, 1), drawn)
  assert.deepEqual(again.map(({ path }) => path), ['/merope/rig/own-face/drawings', '/merope/rig/own-face/drawings/a1/picture'])
})

test('one the server could not draw, or lost, is no picture', async (t) => {
  for (const state of ['failed', 'lost']) {
    api(t, ({ method }) => method === 'post' ? { id: 'a1', state: 'drawing' } : { state })
    assert.equal(await drawOwnFace(request(), false, 1), null)
  }
})

test('a look that does not get through is made again; a server that is gone is given up on', async (t) => {
  let looks = 0
  api(t, ({ method, path }) => {
    if (method === 'post') return { id: 'a1', state: 'drawing' }
    if (path.endsWith('/picture')) return drawn
    if (++looks < 4) throw new Error('offline')
    return { state: 'ready' }
  })
  assert.equal(await drawOwnFace(request(), false, 1), drawn)
  const calls = api(t, ({ method }) => {
    if (method === 'post') return { id: 'a1', state: 'drawing' }
    throw new Error('offline')
  })
  await assert.rejects(drawOwnFace(request(), false, 1), /offline/u)
  assert.equal(calls.length, 6)
})

test('cancelled, no more is asked for and the server is told', async (t) => {
  const early = new AbortController()
  early.abort()
  const none = api(t, () => ({}))
  await assert.rejects(drawOwnFace(request(early.signal), false, 1), { name: 'AbortError' })
  assert.equal(none.length, 0)
  const late = new AbortController()
  const calls = api(t, ({ method }) => {
    if (method === 'post') return { id: 'a1', state: 'drawing' }
    late.abort()
    return { state: 'drawing' }
  })
  await assert.rejects(drawOwnFace(request(late.signal), false, 1), { name: 'AbortError' })
  assert.deepEqual(calls.map(({ method, path }) => `${method} ${path.slice('/merope/rig/own-face/'.length)}`), [
    'post drawings', 'get drawings/a1', 'delete drawings/a1',
  ])
  // Cancelled while the server was taking it up: its answer names what to stop.
  const starting = new AbortController()
  const begun = api(t, ({ method }) => {
    starting.abort()
    return method === 'post' ? { id: 'a2', state: 'drawing' } : undefined
  })
  await assert.rejects(drawOwnFace(request(starting.signal), false, 1), { name: 'AbortError' })
  assert.deepEqual(begun.map(({ method }) => method), ['post', 'delete'])
})

const made = (ownFace?: WithOwnFace['ownFace']) => ({ ownFace }) as WithOwnFace
const refused = Object.assign(new Error('Rig compilation failed'), { status: 400 })

test('offered none, the preflight runs once and is given nothing', async () => {
  const given: unknown[] = []
  await assert.rejects(withOrWithoutOwnFace(undefined, undefined, async (ownFace) => {
    given.push(ownFace)
    throw refused
  }), refused)
  assert.deepEqual(given, [undefined])
})

test('a package with hers that is refused is made once more without them', async () => {
  const own: OwnFaceOptions = { draw: async () => drawn }
  const run = (error: unknown, ownFace: WithOwnFace['ownFace']) => {
    const given: boolean[] = []
    const done = withOrWithoutOwnFace(own, undefined, async (offered, prepared) => {
      given.push(offered !== undefined)
      if (!offered) return 'plain'
      prepared(made(ownFace))
      throw error
    })
    return done.then(result => ({ result, given }), (reason: unknown) => ({ reason, given }))
  }
  const laid = { eyes: true, mouth: false, asked: 2 }
  assert.deepEqual(await run(refused, laid), { result: 'plain', given: [true, false] })
  // Too heavy an atlas is turned away on the page, with no status.
  assert.deepEqual(await run(new Error('Rig atlas exceeds 20 MB'), laid), { result: 'plain', given: [true, false] })
  // A figure without them, a request that failed and a cancel are what they always were.
  const lost = Object.assign(new Error('lost'), { status: 503 })
  const cancelled = new DOMException('cancelled', 'AbortError')
  assert.deepEqual(await run(refused, { eyes: false, mouth: false, asked: 2 }), { reason: refused, given: [true] })
  assert.deepEqual(await run(lost, laid), { reason: lost, given: [true] })
  assert.deepEqual(await run(cancelled, laid), { reason: cancelled, given: [true] })
})

test('the stage says that hers are being drawn, only once they are', async () => {
  const events: RigAssetCompileEvent[] = []
  await withOrWithoutOwnFace({ draw: async () => drawn }, (event) => events.push(event), async (offered) => {
    assert.equal(events.length, 0)
    return offered?.draw(request())
  })
  assert.deepEqual(events, [{ stage: 'pack-atlas', status: 'started', drawing: 'own-face' }])
})

test('stuck are the drawings a part of which passed in neither try', () => {
  const check = (part: string, drawing: string, attempt: number, ...faults: string[]) => ({ part, drawing, attempt, faults })
  const report = (...checks: ReturnType<typeof check>[]) => ({ eyes: true, mouth: false, asked: 4, checks })
  assert.deepEqual(stuckOwnFace(undefined), [])
  assert.deepEqual(stuckOwnFace({ eyes: false, mouth: false, asked: 2 }), [])
  // The eyes passed at once and the mouth at its second try; "ee" never did.
  assert.deepEqual(stuckOwnFace(report(
    check('eyeL', 'smileAh', 0), check('ah', 'smileAh', 0, 'leftover'), check('ah', 'smileAh', 1),
    check('ee', 'ee', 0, 'misplaced'), check('ee', 'ee', 1, 'otherHand'),
  )), ['ee'])
  // Tried only once (its second did not come): importing again asks for the second.
  assert.deepEqual(stuckOwnFace(report(check('ee', 'ee', 0, 'misplaced'))), [])
  // Each eye passed once, never both in one drawing: the postprocess took neither.
  const apart = report(
    check('eyeL', 'smileAh', 0), check('eyeR', 'smileAh', 0, 'notFound'), check('ah', 'smileAh', 0),
    check('eyeL', 'smileAh', 1, 'notFound'), check('eyeR', 'smileAh', 1), check('ee', 'ee', 0),
  )
  assert.deepEqual(stuckOwnFace({ ...apart, eyes: false, mouth: true }), ['smileAh'])
  // Both passed at the second try, and the player would not take them: drawing them anew is no use.
  const refused = report(
    check('eyeL', 'smileAh', 0), check('eyeR', 'smileAh', 0, 'notFound'),
    check('eyeL', 'smileAh', 1), check('eyeR', 'smileAh', 1),
  )
  assert.deepEqual(stuckOwnFace({ ...refused, eyes: false, refused: ['eyes'] }), [])
})
