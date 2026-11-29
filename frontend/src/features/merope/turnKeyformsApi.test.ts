import type { ApiRequestOptions } from '../../services/api'
import type { TurnKeyformsAsked } from './turnKeyformsApi'
import assert from 'node:assert/strict'
import { afterEach, it, mock } from 'node:test'
import { turnKeyformsFor } from '@myriad/figure/testing'
import { ApiError, apiService } from '../../services/api'
import { MeropeApiError } from './api'
import {
  askedAlike,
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
    if (path.endsWith('/psd') || path.endsWith('/keyforms')) throw new ApiError('No such turn keys job', 404, 'turn_keyforms_missing')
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
    () => { throw new ApiError('No such turn keys job', 404, 'turn_keyforms_missing') },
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
function keyedServer(refuse?: (tries: number) => unknown, found: () => unknown = () => null) {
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
  const polled: string[] = []
  let reads = 0
  mock.method(apiService, 'get', async (path: string) => {
    if (path.endsWith('/see-through/turn-keyforms')) {
      reads += 1
      return { job: found() }
    }
    if (path.endsWith('/psd')) return new Blob([new Uint8Array([1])])
    if (path.endsWith('/keyforms')) return keys
    polled.push(path.split('/').pop() ?? '')
    return { jobId: path.split('/').pop(), stage: 'done', done: 1, total: 1 }
  })
  return { keysSent, jobs, polled, reads: () => reads }
}

/** Runs `pending` to its end, the waits made instant; its failure as a value. */
async function outcomeOf<T>(pending: Promise<T>): Promise<T | unknown> {
  mock.timers.enable({ apis: ['setTimeout'] })
  return settled(pending).catch((reason: unknown) => reason)
}

it('a start answered with a server error keeps its key for the next press; a refusal before the claim lets it go', async () => {
  const input = { sourceMasterAssetId: '/media/assets/five-hundred.png' }
  const failing = keyedServer((tries) => (tries <= 3 ? new ApiError('Internal Server Error', 500) : null))
  assert.ok((await outcomeOf(decomposeWithTurnKeyforms(input))) instanceof MeropeApiError)
  assert.equal(failing.keysSent.length, 3, 'a 500 may be a lost answer: sent again')
  assert.ok(await outcomeOf(decomposeWithTurnKeyforms(input)) instanceof File)
  assert.equal(new Set(failing.keysSent).size, 1, 'the next press asks under the same key')
  mock.restoreAll()
  // The See-through client could not be set up: refused before any job is claimed.
  const unset = new ApiError('See-through returned an invalid or unavailable result', 502, 'see_through_upstream_failed', undefined, undefined, {
    error: 'See-through returned an invalid or unavailable result',
    code: 'see_through_upstream_failed',
  })
  const refused = keyedServer((tries) => (tries === 1 ? unset : null))
  const reason = await outcomeOf(decomposeWithTurnKeyforms(input))
  assert.ok(reason instanceof MeropeApiError && reason.code === 'see_through_upstream_failed', String(reason))
  assert.equal(refused.keysSent.length, 1, 'said at once, not sent again')
  await outcomeOf(decomposeWithTurnKeyforms(input))
  assert.notEqual(refused.keysSent[1], refused.keysSent[0], 'refused: the next press is a new start')
})

it('a start with no answer takes the job the server has for the portrait instead of sending again', async () => {
  const input = { sourceMasterAssetId: '/media/assets/adopted.png' }
  const made = { jobId: 'made1', stage: 'generating', done: 0, total: 4, seconds: 2, sourceMasterAssetId: input.sourceMasterAssetId, outfitId: null }
  const server = keyedServer((tries) => (tries === 1 ? new ApiError('Network error', 0, 'NETWORK_ERROR') : null), () => made)
  assert.ok(await outcomeOf(decomposeWithTurnKeyforms(input)) instanceof File)
  assert.equal(server.keysSent.length, 1, 'not sent again')
  assert.deepEqual(server.polled, ['made1'], 'the job found is the one followed')
  mock.restoreAll()
  // A job of the portrait that ended long before this start is not its own: sent again.
  const old = { ...made, jobId: 'old1', stage: 'failed', seconds: 7200 }
  const again = keyedServer((tries) => (tries === 1 ? new ApiError('Bad Gateway', 502) : null), () => old)
  assert.ok(await outcomeOf(decomposeWithTurnKeyforms(input)) instanceof File)
  assert.equal(again.keysSent.length, 2)
  assert.equal(again.keysSent[0], again.keysSent[1])
  assert.deepEqual(again.polled, ['job1'])
})

it('a job ended just now is taken as the unanswered start\'s own; a read that fails sends the start again under its key', async () => {
  const input = { sourceMasterAssetId: '/media/assets/ended.png' }
  const ended = { jobId: 'ended1', stage: 'failed', error: { code: 'see_through_timeout' }, done: 0, total: 4, seconds: 1, sourceMasterAssetId: input.sourceMasterAssetId, outfitId: null }
  const taken = keyedServer((tries) => (tries === 1 ? new ApiError('Network error', 0, 'NETWORK_ERROR') : null), () => ended)
  await outcomeOf(decomposeWithTurnKeyforms(input))
  assert.equal(taken.keysSent.length, 1, 'not sent again: its job is the one found')
  assert.deepEqual(taken.polled, ['ended1'])
  mock.restoreAll()
  const unread = keyedServer(
    (tries) => (tries === 1 ? new ApiError('Network error', 0, 'NETWORK_ERROR') : null),
    () => { throw new ApiError('Bad Gateway', 502) },
  )
  assert.ok(await outcomeOf(decomposeWithTurnKeyforms(input)) instanceof File)
  assert.equal(unread.reads(), 1)
  assert.equal(unread.keysSent.length, 2)
  assert.equal(unread.keysSent[0], unread.keysSent[1], 'sent again under the same key')
})

it('a start given up on is looked for once more, so a job it made is followed, not left running unseen', async () => {
  const input = { sourceMasterAssetId: '/media/assets/late.png' }
  let reads = 0
  const made = { jobId: 'late1', stage: 'generating', done: 0, total: 4, seconds: 12, sourceMasterAssetId: input.sourceMasterAssetId, outfitId: null }
  // Appears only on the read after the last try.
  const server = keyedServer(() => new ApiError('Gateway Timeout', 504), () => (++reads >= 3 ? made : null))
  assert.ok(await outcomeOf(decomposeWithTurnKeyforms(input)) instanceof File)
  assert.equal(server.keysSent.length, 3)
  assert.deepEqual(server.polled, ['late1'])
})

it('a job picked up lets go of the unanswered start of the same portrait', async () => {
  const input = { sourceMasterAssetId: '/media/assets/picked.png' }
  const down = keyedServer(() => new ApiError('Bad Gateway', 502))
  await outcomeOf(decomposeWithTurnKeyforms(input))
  const pending = down.keysSent[0]
  mock.restoreAll()
  const running = { jobId: 'run9', stage: 'generating', done: 0, total: 4, seconds: 40, sourceMasterAssetId: input.sourceMasterAssetId, outfitId: null }
  keyedServer(undefined, () => running)
  assert.ok(await outcomeOf(resumeTurnKeyforms(input)) instanceof File)
  mock.restoreAll()
  const fresh = keyedServer()
  await outcomeOf(decomposeWithTurnKeyforms(input))
  assert.notEqual(fresh.keysSent[0], pending, 'a fresh start does not get the picked-up job back through the old key')
})

it('a page that leaves while a start is sent again keeps its key for the next press', async () => {
  const input = { sourceMasterAssetId: '/media/assets/left.png' }
  const server = keyedServer((tries) => (tries === 1 ? new ApiError('Network error', 0, 'NETWORK_ERROR') : null))
  const leaving = new AbortController()
  mock.timers.enable({ apis: ['setTimeout'] })
  const pending = decomposeWithTurnKeyforms(input, { signal: leaving.signal })
  void pending.catch(() => {})
  // The first try fails; the page leaves during the wait before the next.
  await new Promise((resolve) => setImmediate(resolve))
  leaving.abort()
  mock.timers.tick(5000)
  await assert.rejects(pending, (reason: unknown) => reason instanceof DOMException && reason.name === 'AbortError')
  mock.timers.reset()
  assert.equal(server.keysSent.length, 1)
  assert.ok(await outcomeOf(decomposeWithTurnKeyforms(input)) instanceof File)
  assert.equal(server.keysSent[1], server.keysSent[0], 'the next press goes under the same key')
})

it('a 404 from something in front of the server is read again; the server saying the job is gone is lost', async () => {
  const polls: string[] = []
  const file = await run((path) => {
    if (path.endsWith('/psd')) return new Blob([new Uint8Array([1])])
    if (path.endsWith('/keyforms')) return keys
    polls.push(path)
    if (polls.length === 1) throw new ApiError('Not Found', 404)
    return { jobId: 'job1', stage: 'done', done: 1, total: 1 }
  })
  assert.ok(file instanceof File)
  assert.equal(polls.length, 2, 'the bare 404 was read again')
})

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
  answer = () => { throw new ApiError('Not Found', 404) }
  await assert.rejects(cancelTurnKeyforms('j'), 'a 404 the server did not say is not the job gone')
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

it('a start refused because the portrait runs with other choices follows that job instead', async () => {
  const input = { sourceMasterAssetId: '/media/assets/other-choices.png' }
  const otherRunning = new ApiError('Turn keys of this portrait are being made another way', 409, 'turn_keyforms_other_running', undefined, undefined, {
    error: 'Turn keys of this portrait are being made another way',
    code: 'turn_keyforms_other_running',
    jobId: 'running1',
  })
  const server = keyedServer((tries) => (tries === 1 ? otherRunning : null))
  const seen: Array<[string, boolean | undefined]> = []
  const file = await outcomeOf(decomposeWithTurnKeyforms(input, { onStatus: (status) => seen.push([status.jobId, status.followedInstead]) }))
  assert.ok(file instanceof File, String(file))
  assert.equal(server.keysSent.length, 1, 'nothing else is started')
  assert.deepEqual(server.polled, ['running1'], 'the running job is followed')
  assert.deepEqual(seen, [['running1', true]], 'its statuses say it is followed instead')
  // A job this page started is not said to be followed.
  const own: Array<boolean | undefined> = []
  await outcomeOf(decomposeWithTurnKeyforms(input, { onStatus: (status) => own.push(status.followedInstead) }))
  assert.deepEqual(own, [undefined])
  // That start was answered: the next press is a start of its own.
  assert.notEqual(server.keysSent[1], server.keysSent[0])
})

it('a start refused while the portrait\'s last job is stopping says so and follows nothing', async () => {
  const input = { sourceMasterAssetId: '/media/assets/stopping.png' }
  const cancelling = new ApiError('The last turn keys of this portrait are still stopping', 409, 'turn_keyforms_cancelling', undefined, undefined, {
    error: 'The last turn keys of this portrait are still stopping',
    code: 'turn_keyforms_cancelling',
    jobId: 'stopping1',
  })
  const server = keyedServer(() => cancelling)
  const reason = await outcomeOf(decomposeWithTurnKeyforms(input))
  assert.ok(reason instanceof MeropeApiError && reason.code === 'turn_keyforms_cancelling', String(reason))
  assert.equal(server.keysSent.length, 1, 'not sent again by itself')
  assert.deepEqual(server.polled, [], 'the job stopping is not followed')
})

it('a job is asked alike when its kept job, or its split and parts, and the drawings both said match', () => {
  const mine = { head: true, body: false, plain: false, fromArchive: null, expressions: true, arms: null }
  assert.ok(askedAlike(mine, mine))
  assert.ok(askedAlike(undefined, mine), 'a job that does not say is taken as asked alike')
  assert.ok(askedAlike({ ...mine, arms: true }, mine), 'a drawing one side did not say does not tell them apart')
  assert.ok(!askedAlike({ ...mine, head: false, plain: true }, mine), 'a plain split is not a keyed one')
  assert.ok(!askedAlike({ ...mine, expressions: false }, mine), 'the drawings both said differ')
  const kept = { ...mine, fromArchive: { id: 'a1', refit: true } }
  assert.ok(askedAlike(kept, kept))
  assert.ok(!askedAlike({ ...kept, fromArchive: { id: 'a1', refit: false } }, kept), 'refit or loaded as it was')
  assert.ok(!askedAlike(mine, kept), 'a kept job used again is not a split anew')
})
