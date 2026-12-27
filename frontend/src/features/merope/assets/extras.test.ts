import type { RigAssetCompileEvent } from './compiler'
import type { RigTry } from './extras'
import type { SiteFiner } from './finerPicture'
import type { OwnFaceOptions, WithOwnFace } from './ownFace'
import assert from 'node:assert/strict'
import test from 'node:test'
import { withOrWithoutExtras } from './extras'

const drawn = new Blob([new Uint8Array([2])], { type: 'image/png' })
const own: OwnFaceOptions = { draw: async () => drawn }
const finer: SiteFiner = { url: '/finer.png', paintedFine: false, release: () => {} }
const refused = Object.assign(new Error('Rig compilation failed'), { status: 400 })
const made = (ownFace?: WithOwnFace['ownFace']) => ({ atlas: new Blob(), ownFace }) as WithOwnFace
const request = () => ({ drawing: 'smileAh', picture: drawn, prompt: 'draw it', attempt: 1 as const, signal: new AbortController().signal })

test('with neither, the preflight runs once and is given nothing', async () => {
  const given: RigTry[] = []
  await assert.rejects(withOrWithoutExtras({}, {}, async (attempt) => {
    given.push(attempt)
    await attempt.prepare(async () => made())
    return attempt.preview(async () => { throw refused })
  }), refused)
  assert.equal(given.length, 1)
  assert.ok(!('ownFace' in given[0]) && !('finerMasterUrl' in given[0]))
})

test('a package with hers that is refused is made once more without them', async () => {
  const run = (error: unknown, ownFace: WithOwnFace['ownFace']) => {
    const given: boolean[] = []
    const done = withOrWithoutExtras({ ownFace: own }, {}, async (attempt) => {
      given.push(attempt.ownFace !== undefined)
      if (!attempt.ownFace) return 'plain'
      await attempt.prepare(async () => made(ownFace))
      return attempt.preview(async () => { throw error })
    })
    return done.then((result) => ({ result, given }), (reason: unknown) => ({ reason, given }))
  }
  const laid = { eyes: true, mouth: false, asked: 2 }
  assert.deepEqual(await run(refused, laid), { result: 'plain', given: [true, false] })
  // What the page itself says of the answer has no status.
  assert.deepEqual(await run(new Error('unreadable'), laid), { result: 'plain', given: [true, false] })
  // A figure without them, a request that failed and a cancel are what they always were.
  const lost = Object.assign(new Error('lost'), { status: 503 })
  const cancelled = new DOMException('cancelled', 'AbortError')
  assert.deepEqual(await run(refused, { eyes: false, mouth: false, asked: 2 }), { reason: refused, given: [true] })
  assert.deepEqual(await run(lost, laid), { reason: lost, given: [true] })
  assert.deepEqual(await run(cancelled, laid), { reason: cancelled, given: [true] })
})

test('a postprocess that fails with the finer picture is given hers again without it', async () => {
  const given: Array<[boolean, boolean]> = []
  const result = await withOrWithoutExtras({ finer, ownFace: own }, {}, async ({ finerMasterUrl, ownFace, prepare }) => {
    given.push([finerMasterUrl !== undefined, ownFace !== undefined])
    return prepare(async () => {
      if (finerMasterUrl) throw new Error('out of memory')
      return made({ eyes: true, mouth: true, asked: 2 })
    })
  })
  assert.deepEqual(given, [[true, true], [false, true]])
  assert.deepEqual((result as WithOwnFace).ownFace, { eyes: true, mouth: true, asked: 2 })
})

test('the stage says that hers are being drawn, only once they are', async () => {
  const events: RigAssetCompileEvent[] = []
  await withOrWithoutExtras({ ownFace: own }, { onStage: (event) => events.push(event) }, async ({ ownFace }) => {
    assert.equal(events.length, 0)
    return ownFace?.draw(request())
  })
  assert.deepEqual(events, [{ stage: 'pack-atlas', status: 'started', drawing: 'own-face' }])
})
