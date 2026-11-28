import type { ApiRequestOptions } from '../../services/api'
import type { TurnKeyformsAsked } from './turnKeyformsApi'
import assert from 'node:assert/strict'
import { afterEach, it, mock } from 'node:test'
import { turnKeyformsFor } from '@myriad/figure/testing'
import { ApiError, apiService } from '../../services/api'
import { MeropeApiError } from './api'
import {
  cancelTurnKeyforms,
  decomposeWithTurnKeyforms,
  isTurnKeyformsCancelled,
  isTurnKeyformsLost,
  resumeTurnKeyforms,
  uploadTurnArchive,
} from './turnKeyformsApi'

afterEach(() => mock.restoreAll())

const keys = {
  canvas: [100, 100],
  keyforms: { face: { plus: { box: [0, 0, 10, 10], grid: 2, back: [0, 0, 0, 0, 0, 0, 0, 0] }, minus: { box: [0, 0, 10, 10], grid: 2, back: [0, 0, 0, 0, 0, 0, 0, 0] } } },
}

/** Runs the job with polling waits made instant. */
async function run(get: (path: string) => unknown) {
  mock.timers.enable({ apis: ['setTimeout'] })
  let started = 0
  mock.method(apiService, 'post', async () => ({ jobId: `job${++started}` }))
  mock.method(apiService, 'get', async (path: string) => get(path))
  const pending = decomposeWithTurnKeyforms({ sourceMasterAssetId: '/media/assets/a/b.png' })
  const state = { settled: false }
  void pending.finally(() => { state.settled = true }).catch(() => {})
  while (!state.settled) {
    await new Promise((resolve) => setImmediate(resolve))
    mock.timers.tick(5000)
  }
  mock.timers.reset()
  const file = await pending
  assert.equal(started, 1, 'one job started')
  return file
}

it('keeps polling through a restart, and a job the server lost is told, never started again', async () => {
  const polls: string[] = []
  const outcome = await run((path) => {
    polls.push(path)
    // Generating, then the server goes away for a moment, then no longer has the job (interrupted).
    if (polls.length === 1) return { jobId: 'job1', stage: 'generating', done: 1, total: 4 }
    if (polls.length === 2) throw new ApiError('Bad Gateway', 502)
    throw new ApiError('No such turn keys job', 404, 'turn_keyforms_missing')
  }).then(() => null, (reason: unknown) => reason)
  assert.ok(isTurnKeyformsLost(outcome), String(outcome))
  assert.equal(polls.length, 3, 'read again after the gateway error, and not after the job was gone')
})

it('a job whose result is gone by the time it is fetched is told as lost', async () => {
  const outcome = await run((path) => {
    if (path.endsWith('/psd') || path.endsWith('/keyforms')) throw new ApiError('No such turn keys job', 404)
    return { jobId: 'job1', stage: 'done', done: 1, total: 1 }
  }).then(() => null, (reason: unknown) => reason)
  assert.ok(isTurnKeyformsLost(outcome))
})

it('a refusal is not retried', async () => {
  await assert.rejects(run((path) => {
    if (path.endsWith('job1')) throw new ApiError('Forbidden', 403)
    return { stage: 'done' }
  }))
})

it('a reloaded page picks up the job running for its portrait, without starting another', async () => {
  const running = { jobId: 'run1', stage: 'decomposing', done: 2, total: 5, seconds: 700, sourceMasterAssetId: '/media/assets/a/b.png', outfitId: null }
  mock.timers.enable({ apis: ['setTimeout'] })
  const post = mock.method(apiService, 'post', async () => ({ jobId: 'fresh' }))
  const polled: string[] = []
  mock.method(apiService, 'get', async (path: string) => {
    if (path.endsWith('/see-through/turn-keyforms')) return { job: running }
    polled.push(path)
    if (path.endsWith('/psd')) return new Blob([new Uint8Array([1])])
    if (path.endsWith('/keyforms')) return keys
    return { stage: 'done', done: 5, total: 5 }
  })
  const seen: string[] = []
  const pending = resumeTurnKeyforms({ sourceMasterAssetId: '/media/assets/a/b.png' }, { onStatus: (status) => seen.push(status.stage) })
  const state = { settled: false }
  void pending.finally(() => { state.settled = true }).catch(() => {})
  while (!state.settled) {
    await new Promise((resolve) => setImmediate(resolve))
    mock.timers.tick(5000)
  }
  mock.timers.reset()
  assert.ok(await pending)
  assert.equal(post.mock.callCount(), 0, 'nothing new started')
  assert.ok(polled[0].endsWith('/turn-keyforms/run1'))
  assert.equal(seen[0], 'decomposing', 'its progress shows at once')
})

it('a job for another portrait or another set is not picked up', async () => {
  const job = { jobId: 'run1', stage: 'decomposing', done: 2, total: 5, seconds: 700, sourceMasterAssetId: '/media/assets/a/b.png', outfitId: 'w-1' }
  mock.method(apiService, 'get', async () => ({ job }))
  const post = mock.method(apiService, 'post', async () => ({ jobId: 'fresh' }))
  assert.equal(await resumeTurnKeyforms({ sourceMasterAssetId: '/media/assets/a/b.png' }), null, 'the bust is not the full-body set')
  assert.equal(await resumeTurnKeyforms({ sourceMasterAssetId: '/media/assets/other.png' }, { outfitId: 'w-1' }), null)
  assert.equal(post.mock.callCount(), 0)
  mock.method(apiService, 'get', async () => ({ job: null }))
  assert.equal(await resumeTurnKeyforms({ sourceMasterAssetId: '/media/assets/a/b.png' }), null, 'nothing runs')
})

/** Waits out a promise with the polling waits made instant. */
async function settled<T>(pending: Promise<T>): Promise<T> {
  const state = { settled: false }
  void pending.finally(() => { state.settled = true }).catch(() => {})
  while (!state.settled) {
    await new Promise((resolve) => setImmediate(resolve))
    mock.timers.tick(5000)
  }
  mock.timers.reset()
  return pending
}

/**
 * Picks up `job` as a reloaded page does, the server answering `poll` when asked for it by its id.
 * Returns what was posted (path and body) and how the pick-up ended.
 */
async function pickUp(
  job: Record<string, unknown>,
  poll: (path: string, polls: number) => unknown,
  outfitId?: string,
) {
  mock.timers.enable({ apis: ['setTimeout'] })
  const posted: Array<{ path: string; body: unknown }> = []
  mock.method(apiService, 'post', async (path: string, body: unknown) => {
    posted.push({ path, body })
    return { jobId: `again${posted.length}` }
  })
  let polls = 0
  mock.method(apiService, 'get', async (path: string) => {
    if (path.endsWith('/see-through/turn-keyforms')) return { job }
    if (path.endsWith('/psd')) return new Blob([new Uint8Array([1])])
    if (path.endsWith('/keyforms')) return keys
    return poll(path, ++polls)
  })
  const seen: string[] = []
  const pending = resumeTurnKeyforms(
    { sourceMasterAssetId: '/media/assets/a/b.png' },
    { outfitId, onStatus: (status) => seen.push(status.stage) },
  )
  const outcome: { file?: File | null, reason?: unknown } = await settled(pending).then((file) => ({ file }), (reason: unknown) => ({ reason }))
  return { posted, seen, polls: () => polls, ...outcome }
}

function asked(patch: Partial<TurnKeyformsAsked>): TurnKeyformsAsked {
  return { head: true, body: false, plain: false, fromArchive: null, expressions: null, arms: null, ...patch }
}

const pickedUp = { jobId: 'run1', seconds: 700, sourceMasterAssetId: '/media/assets/a/b.png', outfitId: null }

it('a job done while no page was there is picked up and its result fetched, nothing started', async () => {
  const done = { ...pickedUp, stage: 'done', done: 1, total: 1, asked: asked({}) }
  const fetched: string[] = []
  const { posted, seen, file } = await pickUp(done, (path) => {
    fetched.push(path)
    return done
  })
  assert.ok(file instanceof File)
  assert.ok(turnKeyformsFor(file))
  assert.deepEqual(posted, [], 'nothing started')
  assert.deepEqual(seen, ['done', 'done'], 'done as found, and as read by its id')
  assert.ok(fetched[0].endsWith('/turn-keyforms/run1'), 'asked for by its id: only then does the server count it fetched')
})

it('a job that failed while no page was there is picked up to say why', async () => {
  const failed = { ...pickedUp, stage: 'failed', done: 1, total: 4, error: { error: 'timed out', code: 'see_through_timeout' }, asked: asked({}) }
  const { posted, seen, reason, polls } = await pickUp(failed, () => failed)
  assert.ok(reason instanceof MeropeApiError)
  assert.equal(reason.code, 'see_through_timeout')
  assert.equal(polls(), 1, 'read by its id once: only then does the server count the failure told')
  assert.equal(seen[0], 'failed')
  assert.deepEqual(posted, [], 'a failure is not a lost job: nothing started')
})

it('a job done or failed for another portrait or set is left for its own page', async () => {
  for (const stage of ['done', 'failed']) {
    const asked: string[] = []
    mock.method(apiService, 'get', async (path: string) => {
      asked.push(path)
      return { job: { ...pickedUp, outfitId: 'w-1', stage, done: 1, total: 1 } }
    })
    assert.equal(await resumeTurnKeyforms({ sourceMasterAssetId: '/media/assets/a/b.png' }), null, 'the bust is not the full-body set')
    assert.equal(await resumeTurnKeyforms({ sourceMasterAssetId: '/media/assets/other.png' }, { outfitId: 'w-1' }), null)
    // Not asked for by its id: the server still holds its result, or its failure, for the page whose job it is.
    assert.ok(asked.length === 2 && asked.every((path) => path.endsWith('/see-through/turn-keyforms')), asked.join(' '))
    mock.restoreAll()
  }
})

it('a picked-up job the server lost is told as lost, and nothing is started in its place', async () => {
  const head = await pickUp(
    { ...pickedUp, outfitId: 'w-1', stage: 'decomposing', done: 1, total: 3, asked: asked({ head: true, body: false, expressions: false, arms: false }) },
    () => { throw new ApiError('No such turn keys job', 404) },
    'w-1',
  )
  assert.ok(isTurnKeyformsLost(head.reason), String(head.reason))
  assert.deepEqual(head.posted, [], 'no start of its own')
  assert.equal(head.polls(), 1)
})

it('a job picked up at its end is not started again when the server lost it meanwhile', async () => {
  const lost = () => { throw new ApiError('No such turn keys job', 404, 'turn_keyforms_missing', undefined, undefined, { error: 'No such turn keys job', code: 'turn_keyforms_missing' }) }
  for (const stage of ['done', 'failed'] as const) {
    const { posted, reason } = await pickUp(
      { ...pickedUp, stage, done: 1, total: 1, asked: asked({ head: true, expressions: true, arms: true }) },
      lost,
    )
    assert.deepEqual(posted, [], `${stage}: nothing is run over again`)
    assert.ok(reason instanceof MeropeApiError)
    assert.equal(reason.code, 'turn_keyforms_missing')
    mock.restoreAll()
  }
})

it('a picked-up job the server lost is not started again when its status did not say what it was asked', async () => {
  const { posted, reason } = await pickUp(
    { ...pickedUp, stage: 'decomposing', done: 2, total: 5 },
    () => { throw new ApiError('No such turn keys job', 404, 'turn_keyforms_missing', undefined, undefined, { error: 'No such turn keys job', code: 'turn_keyforms_missing' }) },
  )
  assert.deepEqual(posted, [], 'no request with the defaults')
  assert.ok(reason instanceof MeropeApiError)
  assert.equal(reason.code, 'turn_keyforms_missing', 'shown as the job being lost')
})

it('a job started here sends what the page puts on its result in the query, the job in the body, under a key', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  const posted: Array<{ path: string; body: unknown; key: string | undefined }> = []
  mock.method(apiService, 'post', async (path: string, body: unknown, options?: ApiRequestOptions) => {
    posted.push({ path: path.split('/see-through/')[1], body, key: keyOf(options) })
    return { jobId: 'job1' }
  })
  mock.method(apiService, 'get', async (path: string) => {
    if (path.endsWith('/psd')) return new Blob([new Uint8Array([1])])
    if (path.endsWith('/keyforms')) return keys
    return { jobId: 'job1', stage: 'done', done: 1, total: 1 }
  })
  await settled(decomposeWithTurnKeyforms(
    { sourceMasterAssetId: '/media/assets/a/b.png' },
    { outfitId: 'w-1', parts: { head: false, body: true }, beside: { expressions: false, arms: true } },
  ))
  assert.equal(posted.length, 1)
  assert.equal(posted[0].path, 'turn-keyforms?expressions=false&arms=true')
  assert.deepEqual(posted[0].body, { sourceMasterAssetId: '/media/assets/a/b.png', head: false, body: true })
  assert.match(posted[0].key ?? '', /^rig-[0-9a-f-]{36}$/)
})

function keyOf(options: ApiRequestOptions | undefined): string | undefined {
  return (options?.headers as Record<string, string> | undefined)?.['Idempotency-Key']
}

/**
 * A server that keeps one job per key, as the claim does: the same key gives
 * the same job. `refuse` answers a start before it is kept.
 */
function keyedServer(refuse?: (tries: number) => unknown) {
  const jobs = new Map<string, string>()
  const keysSent: Array<string | undefined> = []
  mock.method(apiService, 'post', async (_path: string, _body: unknown, options?: ApiRequestOptions) => {
    const key = keyOf(options)
    keysSent.push(key)
    const refused = refuse?.(keysSent.length)
    if (refused) throw refused
    if (!key) return { jobId: `unkeyed${keysSent.length}` }
    if (!jobs.has(key)) jobs.set(key, `job${jobs.size + 1}`)
    return { jobId: jobs.get(key) }
  })
  mock.method(apiService, 'get', async (path: string) => {
    if (path.endsWith('/psd')) return new Blob([new Uint8Array([1])])
    if (path.endsWith('/keyforms')) return keys
    return { jobId: path.split('/').pop(), stage: 'done', done: 1, total: 1 }
  })
  return { keysSent, jobs }
}

it('two starts of the same choices before an answer go under one key and make one job', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  const { keysSent, jobs } = keyedServer()
  const input = { sourceMasterAssetId: '/media/assets/double.png' }
  const polled: string[] = []
  const both = Promise.all([
    decomposeWithTurnKeyforms(input, { onStatus: (status) => polled.push(status.jobId) }),
    decomposeWithTurnKeyforms(input, { onStatus: (status) => polled.push(status.jobId) }),
  ])
  await settled(both)
  assert.equal(keysSent.length, 2)
  assert.ok(keysSent[0])
  assert.equal(keysSent[0], keysSent[1], 'one key')
  assert.equal(jobs.size, 1, 'one job')
  assert.deepEqual(polled, ['job1', 'job1'])
  // Answered: the next press is a start of its own.
  mock.timers.enable({ apis: ['setTimeout'] })
  await settled(decomposeWithTurnKeyforms(input))
  assert.notEqual(keysSent[2], keysSent[0])
})

it('a start with no answer is sent again under its key, and a press after it gave up reuses the key', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  const input = { sourceMasterAssetId: '/media/assets/flaky.png' }
  // The connection drops on the first try; the second is answered.
  const once = keyedServer((tries) => (tries === 1 ? new ApiError('Network error', 0, 'NETWORK_ERROR') : null))
  assert.ok(await settled(decomposeWithTurnKeyforms(input)) instanceof File)
  assert.equal(once.keysSent.length, 2)
  assert.equal(once.keysSent[0], once.keysSent[1], 'sent again under the same key')
  assert.equal(once.jobs.size, 1)
  mock.restoreAll()
  // No answer to any try (the server is down): it gives up; the user presses again later.
  mock.timers.enable({ apis: ['setTimeout'] })
  const down = keyedServer((tries) => (tries <= 3 ? new ApiError('Bad Gateway', 502) : null))
  await assert.rejects(settled(decomposeWithTurnKeyforms(input)))
  assert.equal(down.keysSent.length, 3, 'three tries, then given up')
  mock.timers.enable({ apis: ['setTimeout'] })
  assert.ok(await settled(decomposeWithTurnKeyforms(input)) instanceof File)
  assert.equal(new Set(down.keysSent).size, 1, 'the press after it went under the same key')
  assert.equal(down.jobs.size, 1)
})

it('a key the server refuses as given for other choices is let go, and is not sent again on its own', async () => {
  mock.timers.enable({ apis: ['setTimeout'] })
  const input = { sourceMasterAssetId: '/media/assets/reused.png' }
  const reused = new ApiError('Idempotency-Key was already used for a different request', 422, 'idempotency_key_reused', undefined, undefined, {
    error: 'Idempotency-Key was already used for a different request',
    code: 'idempotency_key_reused',
  })
  const { keysSent } = keyedServer((tries) => (tries === 1 ? reused : null))
  const outcome = await settled(decomposeWithTurnKeyforms(input)).then(() => null, (reason: unknown) => reason)
  assert.ok(outcome instanceof MeropeApiError)
  assert.equal(outcome.code, 'idempotency_key_reused')
  assert.equal(keysSent.length, 1, 'not tried again by itself')
  mock.timers.enable({ apis: ['setTimeout'] })
  await settled(decomposeWithTurnKeyforms(input))
  assert.notEqual(keysSent[1], keysSent[0], 'the next press has a key of its own')
})

it('a cancel says how the job stood', async () => {
  const answers: Record<string, () => unknown> = {
    running: () => ({ jobId: 'j', stage: 'generating', done: 1, total: 4 }),
    cancelled: () => ({ jobId: 'j', stage: 'failed', error: { error: 'The turn keys job was cancelled', code: 'turn_keyforms_cancelled' } }),
    done: () => ({ jobId: 'j', stage: 'done', done: 1, total: 1 }),
    failed: () => ({ jobId: 'j', stage: 'failed', error: { code: 'see_through_timeout' } }),
    gone: () => { throw new ApiError('No such turn keys job', 404, 'turn_keyforms_missing') },
  }
  const asked: string[] = []
  let answer = answers.running
  mock.method(apiService, 'post', async (path: string) => {
    asked.push(path)
    return answer()
  })
  const outcomes: string[] = []
  for (const name of ['running', 'cancelled', 'done', 'failed', 'gone']) {
    answer = answers[name]
    outcomes.push((await cancelTurnKeyforms('j 1')).outcome)
  }
  assert.deepEqual(outcomes, ['stopping', 'cancelled', 'finished', 'failed', 'lost'])
  assert.ok(asked.every((path) => path.endsWith('/merope/rig/see-through/turn-keyforms/j%201/cancel')), asked[0])
  answer = () => { throw new ApiError('Network error', 0, 'NETWORK_ERROR') }
  await assert.rejects(cancelTurnKeyforms('j'), 'a cancel that did not get through is not taken as done')
})

it('a job polled to its end cancelled is told as cancelled', async () => {
  const outcome = await run(() => ({ jobId: 'job1', stage: 'failed', error: { error: 'The turn keys job was cancelled', code: 'turn_keyforms_cancelled' } }))
    .then(() => null, (reason: unknown) => reason)
  assert.ok(isTurnKeyformsCancelled(outcome))
  assert.ok(!isTurnKeyformsLost(outcome))
})

it('an uploaded zip goes in pieces, in order, then is kept for the set it was chosen in', async () => {
  const pieces: Array<{ path: string; size: number }> = []
  mock.method(apiService, 'put', async (path: string, piece: Blob) => {
    pieces.push({ path, size: piece.size })
    return { received: 0 }
  })
  const post = mock.method(apiService, 'post', async () => ({ id: 'kept1' }))
  const zip = new Blob([new Uint8Array(20 * 1024 * 1024)])
  const sent: number[] = []
  const id = await uploadTurnArchive(zip, 'w-1', (done) => sent.push(done))
  assert.equal(id, 'kept1')
  assert.deepEqual(pieces.map(({ path }) => path.split('?')[1]), ['offset=0', 'offset=8388608', 'offset=16777216'])
  assert.deepEqual(pieces.map(({ size }) => size), [8388608, 8388608, 4194304])
  assert.deepEqual(sent, [8388608, 16777216, 20971520])
  const upload = pieces[0].path.split('?')[0].split('/').pop()
  assert.match(upload ?? '', /^[0-9a-f]{32}$/)
  assert.ok(pieces.every(({ path }) => path.includes(`/see-through/turn-archive-uploads/${upload}?`)))
  const finish = post.mock.calls[0].arguments[0] as string
  assert.ok(finish.endsWith(`/full-body/w-1/see-through/turn-archive-uploads/${upload}`), finish)
})
