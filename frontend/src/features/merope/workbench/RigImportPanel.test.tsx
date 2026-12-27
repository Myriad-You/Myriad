import type { ReactNode } from 'react'
import type { ApiRequestOptions } from '../../../services/api'
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { after, afterEach, before, it, mock } from 'node:test'
import { compileFunction } from 'node:vm'
import errors from '../../../i18n/errors.en-US.json'
import * as localeCopy from '../../../i18n/localeCopy'
import merope from '../../../i18n/merope.en-US.json'
import * as api from '../../../services/api'

const { ApiError, apiService } = api
const require = createRequire(import.meta.url)
const { JSDOM } = require(require.resolve('jsdom', { paths: [require.resolve('isomorphic-dompurify')] }))
const { build } = createRequire(import.meta.resolve('tsx/package.json'))('esbuild')

const PORTRAIT = '/media/assets/a/b.png'

/**
 * The bust's rig panel as the workbench wires it: the import hook driving the
 * turn-keys client, which talks to `apiService` (mocked per test).
 */
const HARNESS = `
import { createElement } from 'react'
import { decomposeWithTurnKeyforms, resumeTurnKeyforms } from '../turnKeyformsApi'
import { RigImportPanel } from './RigImportPanel'
import { useRigImport } from './useRigImport'
export { SettingsButton } from '../../../components/settings/items/SettingsButton'

export function Harness({ onPreflight, drawings, portrait, onCommit }) {
  const input = { sourceMasterAssetId: portrait ?? ${JSON.stringify(PORTRAIT)} }
  const rig = useRigImport({
    sourceMasterAssetId: input.sourceMasterAssetId,
    seeThroughTokenConfigured: true,
    onSaveSeeThroughToken: async () => {},
    onDecomposeRigPsd: (onStatus, signal, fromArchive, _parts, beside) =>
      decomposeWithTurnKeyforms(input, { fromArchive, beside, onStatus, signal }),
    onDecomposePlainPsd: (signal, onStatus, beside) =>
      decomposeWithTurnKeyforms(input, { plain: true, beside, onStatus, signal }),
    onResumeRigPsd: (onStatus, signal) => resumeTurnKeyforms(input, { onStatus, signal }),
    onPreflightRigPsd: onPreflight,
    onGenerateAiExpressions: drawings?.expressions,
    onGenerateArmVariants: drawings?.arms,
    awaitArmVariants: drawings?.armsSettled,
    onCommitRigPsd: onCommit ?? (async () => ({ partCount: 1, score: 1 })),
  })
  return createElement(RigImportPanel, { rig, seeThroughTokenConfigured: true, aiExpressions: [], canGenerateAiExpressions: false })
}
`

const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/' })
const confirms: string[] = []
dom.window.confirm = (message: string) => {
  confirms.push(message)
  return true
}
const prior = new Map<string, PropertyDescriptor | undefined>()
before(() => {
  for (const [key, value] of Object.entries({ window: dom.window, document: dom.window.document, localStorage: dom.window.localStorage, IS_REACT_ACT_ENVIRONMENT: true })) {
    prior.set(key, Object.getOwnPropertyDescriptor(globalThis, key))
    Object.defineProperty(globalThis, key, { configurable: true, value })
  }
})
after(() => {
  dom.window.close()
  for (const [key, descriptor] of prior) {
    if (descriptor) Object.defineProperty(globalThis, key, descriptor)
    else Reflect.deleteProperty(globalThis, key)
  }
})

const { act, createElement } = require('react') as typeof import('react')
const { createRoot } = require('react-dom/client') as typeof import('react-dom/client')

const toasts: string[] = []
/** The settings kit: its real button (set once bundled), the rest as plain stand-ins. */
const settings: Record<string, unknown> = {
  CheckboxItem: ({ label, value, onChange, disabled }: { label: string; value: boolean; onChange: (value: boolean) => void; disabled?: boolean }) =>
    createElement('input', { 'type': 'checkbox', 'aria-label': label, 'checked': value, disabled, 'onChange': () => onChange(!value) }),
  InputItem: () => null,
  GitHubProjectBadge: () => null,
  SettingTitleTag: ({ children }: { children?: ReactNode }) => createElement('span', null, children),
}
function format(template: string, values: Record<string, string | number>) {
  return template.replace(/\{(\w+)\}/g, (_, key: string) => String(values[key] ?? ''))
}

type Preflight = (file: File, onStage: unknown, signal: AbortSignal, options: { aiExpressions: boolean; armVariants: boolean; redrawOwnFace?: readonly string[]; makeFiner?: boolean }) => Promise<unknown>
type Commit = () => Promise<{ partCount: number; score: number }>
interface HarnessProps { onPreflight: Preflight; drawings?: Drawings; portrait?: string; onCommit?: Commit }
interface Drawings { expressions?: () => Promise<void>; arms?: () => Promise<void>; armsSettled?: () => Promise<void> }

async function harness(): Promise<(props: HarnessProps) => ReactNode> {
  const bundle = await build({
    stdin: { contents: HARNESS, resolveDir: new URL('.', import.meta.url).pathname, loader: 'tsx', sourcefile: 'harness.tsx' },
    bundle: true,
    write: false,
    platform: 'node',
    format: 'cjs',
    packages: 'external',
    define: { 'import.meta.env': '{}' },
    plugins: [{
      name: 'boundaries',
      setup(builder: { onResolve: (options: { filter: RegExp }, resolve: (args: { path: string }) => { path: string; external: boolean }) => void }) {
        builder.onResolve(
          { filter: /(\/components\/settings|contexts\/I18nContext|services\/api|i18n\/localeCopy|utils\/toastManager|\.css)$/ },
          ({ path }) => ({ path, external: true }),
        )
      },
    }],
  })
  const mockRequire = (path: string) => {
    if (path.endsWith('.css')) return {}
    if (path.endsWith('/components/settings')) return settings
    if (path.endsWith('/I18nContext')) return { useI18n: () => ({ t: { merope, errors }, format, locale: 'en-US' }) }
    if (path.endsWith('/services/api')) return api
    if (path.endsWith('/i18n/localeCopy')) return localeCopy
    if (path.endsWith('/utils/toastManager')) return { showStickyToast: ({ message }: { message: string }) => toasts.push(message) }
    return require(path)
  }
  const module = { exports: {} as { Harness: (props: HarnessProps) => ReactNode; SettingsButton: unknown } }
  compileFunction(bundle.outputFiles[0].text, ['require', 'module', 'exports'])(mockRequire, module, module.exports)
  settings.SettingsButton = module.exports.SettingsButton
  return module.exports.Harness
}

const Harness = await harness()

interface Server {
  /** The job's status as a poll reads it, by how many polls came before. */
  poll: (polls: number) => unknown
  /** The answer to a cancel. */
  cancel?: () => unknown
  /** The job the server has for a page opened now. */
  pickUp?: unknown
  /** Thrown at a start instead of its job's id: a refusal. */
  refuseStart?: () => unknown
  /** The kept jobs the archive list reads. */
  archives?: unknown[]
  /** Thrown at a dismiss instead of its answer, by which try it is (from 1). */
  refuseDismiss?: (tries: number) => unknown
}

function serve(server: Server) {
  const starts: Array<{ path: string; body: unknown; key: string | undefined }> = []
  const cancels: string[] = []
  const dismissed: string[] = []
  let dismissTries = 0
  let polls = 0
  mock.method(apiService, 'post', async (path: string, _body: unknown, options?: ApiRequestOptions) => {
    if (path.endsWith('/cancel')) {
      cancels.push(path)
      return server.cancel?.()
    }
    if (path.endsWith('/dismiss')) {
      const refused = server.refuseDismiss?.(++dismissTries)
      if (refused) throw refused
      dismissed.push(path)
      return { dismissed: true }
    }
    starts.push({ path, body: _body, key: (options?.headers as Record<string, string> | undefined)?.['Idempotency-Key'] })
    const refused = server.refuseStart?.()
    if (refused) throw refused
    return { jobId: `job${starts.length}` }
  })
  mock.method(apiService, 'get', async (path: string) => {
    if (path.endsWith('/see-through/turn-keyforms')) return { job: server.pickUp ?? null }
    if (path.endsWith('/see-through/turn-archives')) return { archives: server.archives ?? [], advisedPerMaster: 4 }
    if (path.endsWith('/psd')) return new Blob([new Uint8Array([1])])
    if (path.endsWith('/keyforms')) return {}
    if (/\/turn-keyforms\/[^/]+$/.test(path)) return server.poll(++polls)
    return {}
  })
  return { starts, cancels, dismissed, polls: () => polls }
}

const running = (jobId = 'job1') => ({ jobId, stage: 'generating', phase: 'bust', done: 1, total: 4, seconds: 30 })
const cancelledStatus = { jobId: 'job1', stage: 'failed', error: { error: 'The turn keys job was cancelled', code: 'turn_keyforms_cancelled' } }
function gone() { throw new ApiError('No such turn keys job', 404, 'turn_keyforms_missing') }
function interrupted() { throw new ApiError('The turn keys job was interrupted', 404, 'turn_keyforms_interrupted') }

let root: ReturnType<typeof createRoot> | null = null
afterEach(async () => {
  if (root) await act(async () => root?.unmount())
  root = null
  mock.timers.reset()
  mock.restoreAll()
  confirms.length = 0
  toasts.length = 0
})

const text = () => dom.window.document.body.textContent as string
function button(label: string) {
  return [...dom.window.document.querySelectorAll('button')].find((element) => element.textContent === label) as HTMLButtonElement | undefined
}
/** Presses a button as a user does: focused, then clicked. */
function click(label: string) {
  return act(async () => {
    const found = button(label)
    assert.ok(found, `a button "${label}" in: ${text()}`)
    found.focus()
    found.click()
  })
}
const focused = () => dom.window.document.activeElement as HTMLElement | null
/** The options of every focus the page moved, as `focus()` was called with them. */
const focusOptions: unknown[] = []
const ownFocus = dom.window.HTMLElement.prototype.focus
dom.window.HTMLElement.prototype.focus = function (this: HTMLElement, options?: FocusOptions) {
  focusOptions.push(options)
  return ownFocus.call(this, options)
}

/** Lets the page and its polls run, the five seconds between polls passing at once. */
async function pass(rounds = 3) {
  for (let round = 0; round < rounds; round++) {
    await act(async () => {
      await new Promise((resolve) => setImmediate(resolve))
      mock.timers.tick(5000)
      await new Promise((resolve) => setImmediate(resolve))
    })
  }
}

async function open(onPreflight: Preflight = () => new Promise(() => {}), drawings?: Drawings, onCommit?: Commit) {
  mock.timers.enable({ apis: ['setTimeout'] })
  root = createRoot(dom.window.document.getElementById('root'))
  await act(async () => root?.render(createElement(Harness, { onPreflight, drawings, onCommit })))
  await pass(1)
}

async function startEnhancing() {
  await click(merope.rigModeBustEnhanced)
  await click(merope.rigEnhanceGenerate)
  await pass(1)
}

function keptOf(n: number) {
  return {
    id: `20261129-00000${n}-abcdef0${n}`,
    createdAt: new Date(1_800_000_000_000 + n * 1000).toISOString(),
    outfitId: null,
    sourceMasterAssetId: PORTRAIT,
    parent: null,
    redrawn: [],
    bytes: 1024 * 1024,
    current: true,
  }
}

it('past the advised count of kept packages the owner is asked to delete some, and a job removes none', async () => {
  const deletes: string[] = []
  mock.method(apiService, 'delete', async (path: string) => { deletes.push(path) })
  serve({
    poll: (polls) => (polls < 2 ? running() : { jobId: 'job1', stage: 'done', done: 4, total: 4, seconds: 60 }),
    archives: [1, 2, 3, 4, 5].map(keptOf),
  })
  await open(async () => ({ partCount: 1, report: { score: 1, issues: [] }, prepared: { reconciliation: null, source: {} }, partSearch: null }))
  await click(merope.rigModeBustEnhanced)
  await pass(1)
  const over = merope.turnArchivesOverAdvised.replace('{count}', '5').replace('{advised}', '4')
  assert.ok(text().includes(over), `asked to delete some: ${text()}`)
  await click(merope.rigEnhanceGenerate)
  await pass(5)
  assert.ok(text().includes(merope.motionPsdCommit), `the job's result is delivered: ${text()}`)
  assert.deepEqual(deletes, [], 'nothing deleted but by the owner')
})

it('within the advised count the list says how many are kept', async () => {
  serve({ poll: () => running(), archives: [1, 2].map(keptOf) })
  await open()
  await click(merope.rigModeBustEnhanced)
  await pass(1)
  assert.ok(text().includes(merope.turnArchivesCount.replace('{count}', '2')), text())
  assert.ok(!text().includes(merope.turnArchivesOverAdvised.slice(0, 10)))
})

it('the list says how much every saved package takes together, other portraits\' too', async () => {
  const other = { ...keptOf(3), sourceMasterAssetId: '/media/assets/c/d.png', bytes: 3 * 1024 * 1024 }
  serve({ poll: () => running(), archives: [keptOf(1), keptOf(2), other] })
  await open()
  await click(merope.rigModeBustEnhanced)
  await pass(1)
  assert.ok(text().includes(merope.turnArchivesCount.replace('{count}', '2')), text())
  assert.ok(text().includes(merope.turnArchivesTotal.replace('{size}', '5')), `five MB in all: ${text()}`)
})

it('a double press of start sends one start, under a key', async () => {
  const server = serve({ poll: () => running() })
  await open()
  await click(merope.rigModeBustEnhanced)
  // Each press its own event, as a browser delivers a double click.
  await act(async () => button(merope.rigEnhanceGenerate)?.click())
  await act(async () => button(merope.rigEnhanceGenerate)?.click())
  await pass(2)
  assert.equal(server.starts.length, 1)
  assert.match(server.starts[0].key ?? '', /^rig-/)
  assert.ok(text().includes(merope.rigEnhanceTitle), 'its progress shows')
})

it('cancel asks first, shows the job stopping, then cancelled, and starts nothing', async () => {
  let cancelAsked = false
  const server = serve({
    poll: () => (cancelAsked ? cancelledStatus : running()),
    cancel: () => {
      cancelAsked = true
      return running()
    },
  })
  await open()
  await startEnhancing()
  await click(merope.rigJobCancel)
  assert.deepEqual(confirms, [merope.rigJobCancelConfirm], 'confirmed first')
  assert.deepEqual(server.cancels, ['/merope/rig/see-through/turn-keyforms/job1/cancel'])
  assert.ok(text().includes(merope.rigJobCancelling))
  const stopping = button(merope.rigJobCancel)
  assert.ok(stopping?.disabled, 'disabled while it stops, keeping its name')
  assert.equal(focused()?.textContent, merope.rigJobCancelling, 'the focus goes to what it says')
  assert.deepEqual(focusOptions.at(-1), { preventScroll: true }, 'without scrolling the page')
  await pass(2)
  assert.ok(text().includes(merope.rigJobCancelled), `${toasts.join(' | ')} :: ${text()}`)
  assert.ok(!text().includes(merope.rigEnhanceTitle), 'its progress is gone')
  assert.ok(focused()?.textContent?.includes(merope.rigJobCancelled), 'the focus is not dropped to the page')
  assert.deepEqual(toasts, [], 'a cancel is not an error')
  assert.equal(server.starts.length, 1)
})

it('a cancel declined at the confirmation sends nothing', async () => {
  const server = serve({ poll: () => running() })
  await open()
  await startEnhancing()
  dom.window.confirm = (message: string) => {
    confirms.push(message)
    return false
  }
  try {
    await click(merope.rigJobCancel)
  } finally {
    dom.window.confirm = (message: string) => {
      confirms.push(message)
      return true
    }
  }
  assert.deepEqual(server.cancels, [])
  assert.ok(!text().includes(merope.rigJobCancelling))
})

it('a cancel that finds the job finished says so, and its result goes on to the preflight', async () => {
  let finished = false
  serve({
    poll: () => (finished ? { jobId: 'job1', stage: 'done', phase: 'bust', done: 1, total: 1, seconds: 600 } : running()),
    cancel: () => {
      finished = true
      return { jobId: 'job1', stage: 'done', done: 1, total: 1 }
    },
  })
  const preflighted: File[] = []
  await open(async (file) => {
    preflighted.push(file)
    return new Promise(() => {})
  })
  await startEnhancing()
  await click(merope.rigJobCancel)
  assert.ok(text().includes(merope.rigJobFinishedFirst), text())
  assert.equal(button(merope.rigJobCancel), undefined, 'nothing left to cancel')
  await pass(2)
  assert.equal(preflighted.length, 1, 'the result is preflighted')
  assert.ok(text().includes(merope.rigJobFinishedFirst))
  assert.ok(!text().includes(merope.rigJobCancelled))
})

it('focus the user put elsewhere is left there when the job ends', async () => {
  let cancelAsked = false
  serve({
    poll: () => (cancelAsked ? cancelledStatus : running()),
    cancel: () => {
      cancelAsked = true
      return running()
    },
  })
  const outside = dom.window.document.createElement('input')
  dom.window.document.body.append(outside)
  try {
    await open()
    await startEnhancing()
    await click(merope.rigJobCancel)
    await act(async () => outside.focus())
    const asked = focusOptions.length
    await pass(2)
    assert.ok(text().includes(merope.rigJobCancelled))
    assert.equal(focused(), outside, 'not pulled back to the panel')
    assert.equal(focusOptions.length, asked, 'nothing focused by the page')
  } finally {
    outside.remove()
  }
})

it('a cancel answered by a 404 the server did not say leaves Cancel to press again', async () => {
  serve({ poll: () => running(), cancel: () => { throw new ApiError('Not Found', 404) } })
  await open()
  await startEnhancing()
  await click(merope.rigJobCancel)
  assert.ok(text().includes(merope.rigJobCancelFailed), text())
  assert.ok(!text().includes(merope.rigJobCancelling))
  const again = button(merope.rigJobCancel)
  assert.ok(again && !again.disabled, 'pressable')
})

it('a cancel that does not get through says so, and can be asked again', async () => {
  let reachable = false
  const server = serve({
    poll: () => running(),
    cancel: () => {
      if (!reachable) throw new ApiError('Network error', 0, 'NETWORK_ERROR')
      return running()
    },
  })
  await open()
  await startEnhancing()
  await click(merope.rigJobCancel)
  assert.ok(text().includes(merope.rigJobCancelFailed), text())
  assert.ok(text().includes(merope.rigEnhanceTitle), 'the job is shown running on')
  reachable = true
  await click(merope.rigJobCancel)
  assert.equal(server.cancels.length, 2)
  assert.ok(text().includes(merope.rigJobCancelling))
})

it('a cancel that did not get through is not said any more once the job finishes', async () => {
  let finished = false
  serve({
    poll: () => (finished ? { jobId: 'job1', stage: 'done', phase: 'bust', done: 1, total: 1, seconds: 600 } : running()),
    cancel: () => { throw new ApiError('Network error', 0, 'NETWORK_ERROR') },
  })
  await open()
  await startEnhancing()
  await click(merope.rigJobCancel)
  assert.ok(text().includes(merope.rigJobCancelFailed))
  finished = true
  await pass(2)
  assert.ok(!text().includes(merope.rigJobCancelFailed), text())
  assert.ok(!text().includes(merope.rigJobFinishedFirst), 'it was never asked of the server')
})

it('a job the server lost shows a retry, starts nothing by itself, and starts anew only when pressed', async () => {
  // Gone once: the job started again by the press runs.
  const server = serve({ poll: (polls) => (polls === 2 ? gone() : running(`job${polls < 2 ? 1 : 2}`)) })
  await open()
  await startEnhancing()
  await pass(2)
  assert.ok(text().includes(merope.rigJobLostTitle), text())
  assert.ok(text().includes(merope.rigJobLost))
  assert.deepEqual(toasts, [])
  await pass(6)
  assert.equal(server.starts.length, 1, 'nothing started by itself')
  await click(merope.rigJobRetry)
  await pass(1)
  assert.equal(server.starts.length, 2, 'started again when pressed')
  assert.notEqual(server.starts[1].key, server.starts[0].key, 'a press of its own')
  assert.ok(!text().includes(merope.rigJobLostTitle))
})

it('a job the server says was interrupted shows the retry, as a lost one, and starts nothing', async () => {
  const server = serve({ poll: (polls) => (polls >= 2 ? interrupted() : running()) })
  await open()
  await startEnhancing()
  await pass(3)
  assert.ok(text().includes(merope.rigJobLostTitle), text())
  assert.ok(button(merope.rigJobRetry))
  assert.equal(server.starts.length, 1, 'nothing started by itself')
})

it('a job whose cancel was asked elsewhere shows as stopping, then cancelled', async () => {
  // Cancelled from another tab, or before this page was reloaded.
  const server = serve({
    pickUp: { ...running('run1'), sourceMasterAssetId: PORTRAIT, outfitId: null, cancelRequested: true },
    poll: (polls) => (polls >= 5 ? { ...cancelledStatus, jobId: 'run1' } : { ...running('run1'), cancelRequested: true }),
  })
  await open()
  await pass(1)
  assert.ok(text().includes(merope.rigJobCancelling), text())
  assert.ok(button(merope.rigJobCancel)?.disabled, 'not asked again')
  await pass(6)
  assert.ok(text().includes(merope.rigJobCancelled), text())
  assert.deepEqual(server.cancels, [], 'this page asked no cancel')
  assert.equal(server.starts.length, 0)
})

it('a job picked up after a reload that was interrupted shows the retry, and starts nothing', async () => {
  const server = serve({
    pickUp: { ...running('run1'), sourceMasterAssetId: PORTRAIT, outfitId: null },
    poll: gone,
  })
  await open()
  await pass(3)
  assert.ok(text().includes(merope.rigJobLostTitle), text())
  assert.ok(button(merope.rigJobRetry))
  assert.equal(server.starts.length, 0)
})

it('a job interrupted while the page was closed is shown on opening it until it is dismissed', async () => {
  // As the server keeps it: failed as interrupted, its process gone, and not set aside.
  const server = serve({
    pickUp: { jobId: 'run1', stage: 'failed', error: { error: 'gone', code: 'job_interrupted' }, sourceMasterAssetId: PORTRAIT, outfitId: null },
    poll: interrupted,
  })
  await open()
  await pass(3)
  assert.ok(text().includes(merope.rigJobLostTitle), `its end is shown: ${text()}`)
  await click(merope.rigJobDismiss)
  await pass(1)
  assert.equal(server.dismissed.length, 1, 'set aside on the server too')
  assert.ok(server.dismissed[0].endsWith('/turn-keyforms/run1/dismiss'), server.dismissed[0])
  assert.ok(!text().includes(merope.rigJobLostTitle), `no longer shown: ${text()}`)
  assert.ok(!button(merope.rigJobDismiss))
  assert.equal(server.starts.length, 0)
})

it('a dismiss the server does not take says so and leaves the end shown, to be dismissed again', async () => {
  const server = serve({
    pickUp: { jobId: 'run1', stage: 'failed', error: { error: 'gone', code: 'job_interrupted' }, sourceMasterAssetId: PORTRAIT, outfitId: null },
    poll: interrupted,
    refuseDismiss: (tries) => (tries === 1 ? new ApiError('Service unavailable', 503) : undefined),
  })
  await open()
  await pass(3)
  assert.ok(!text().includes(merope.rigJobDismissFailed))
  await click(merope.rigJobDismiss)
  await pass(1)
  assert.ok(text().includes(merope.rigJobDismissFailed), `told it did not go through: ${text()}`)
  assert.ok(text().includes(merope.rigJobLostTitle), `its end still shown: ${text()}`)
  await click(merope.rigJobDismiss)
  await pass(1)
  assert.equal(server.dismissed.length, 1)
  assert.ok(!text().includes(merope.rigJobDismissFailed), text())
  assert.ok(!button(merope.rigJobDismiss))
})

it('a result the server could not keep is said not kept once it is back, until another start', async () => {
  const preflighted: File[] = []
  serve({
    poll: (polls) => (polls < 3
      ? running()
      : polls === 3
        ? { jobId: 'job1', stage: 'done', done: 1, total: 1, seconds: 60, archiveId: null, notKept: true }
        : running('job2')),
  })
  await open(async (file) => {
    preflighted.push(file)
    return { partCount: 1, report: { score: 1, issues: [] }, prepared: { reconciliation: null, source: {} }, partSearch: null }
  })
  await startEnhancing()
  assert.ok(!text().includes(merope.rigJobNotKept), 'not while it runs')
  await pass(5)
  assert.equal(preflighted.length, 1, 'the result is delivered')
  assert.ok(text().includes(merope.rigJobNotKept), `said not kept: ${text()}`)
  await click(merope.rigEnhanceGenerate)
  await pass(1)
  assert.ok(!text().includes(merope.rigJobNotKept), `a new start clears it: ${text()}`)
})

it('a job\'s end without a result stays until another start, which clears it', async () => {
  const server = serve({
    // The first job ends cancelled; the next one runs.
    poll: (polls) => (polls === 2 ? cancelledStatus : running(polls < 2 ? 'job1' : 'job2')),
  })
  await open()
  await startEnhancing()
  await pass(3)
  assert.ok(text().includes(merope.rigJobCancelled), text())
  assert.ok(button(merope.rigJobDismiss), 'it can be dismissed')
  await click(merope.rigEnhanceGenerate)
  await pass(1)
  assert.equal(server.starts.length, 2)
  assert.ok(!button(merope.rigJobDismiss), 'a new start clears it')
  assert.deepEqual(server.dismissed, [], 'nothing set aside but by the user')
})

it('a start refused because the portrait runs with other choices shows that job, and Cancel goes to it', async () => {
  const otherRunning = new ApiError('Turn keys of this portrait are being made another way', 409, 'turn_keyforms_other_running', undefined, undefined, {
    error: 'Turn keys of this portrait are being made another way',
    code: 'turn_keyforms_other_running',
    jobId: 'other1',
  })
  const server = serve({ poll: () => running('other1'), cancel: () => running('other1'), refuseStart: () => otherRunning })
  await open()
  await startEnhancing()
  await pass(1)
  assert.ok(text().includes(merope.rigEnhanceTitle), `its progress shows: ${text()}`)
  assert.deepEqual(toasts, [], 'not shown as an error')
  await click(merope.rigJobCancel)
  assert.deepEqual(server.cancels, ['/merope/rig/see-through/turn-keyforms/other1/cancel'])
  assert.equal(server.starts.length, 1, 'nothing else is started')
})

it('a start refused while the portrait\'s last job is stopping says so in words', async () => {
  const cancelling = new ApiError('The last turn keys of this portrait are still stopping', 409, 'turn_keyforms_cancelling', undefined, undefined, {
    error: 'The last turn keys of this portrait are still stopping',
    code: 'turn_keyforms_cancelling',
    jobId: 'stopping1',
  })
  serve({ poll: () => running('stopping1'), refuseStart: () => cancelling })
  await open()
  await startEnhancing()
  await pass(1)
  assert.equal(toasts.length, 1)
  assert.ok(toasts[0].startsWith(errors.byCode.turn_keyforms_cancelling), toasts[0])
  assert.ok(!toasts[0].includes('409'), 'not a bare status')
})

/** A 409 naming the portrait's job `jobId`, running with other choices. */
function otherRunning(jobId: string) {
  return new ApiError('Turn keys of this portrait are being made another way', 409, 'turn_keyforms_other_running', undefined, undefined, {
    error: 'Turn keys of this portrait are being made another way',
    code: 'turn_keyforms_other_running',
    jobId,
  })
}

// Another tab's plain split: no turn keyed, no drawings put on it.
const plainAsked = { head: false, body: false, plain: true, fromArchive: null, expressions: false, arms: false }
function followed(polls: number, end: () => unknown) {
  return polls < 4
  ? { ...running('plain1'), phase: 'plain', asked: plainAsked }
  : end()
}
// The one choice the enhanced rig still offers: the gesture arms.
const armsBox = () => dom.window.document.querySelector(`input[aria-label="${merope.rigEnhanceArms}"]`) as HTMLInputElement

/** The user's keyed bust, with its expressions and arms: not the followed plain split. */
function assertOwnStart(start: { path: string; body: unknown }) {
  assert.ok(!(start.body as Record<string, unknown>).plain, `a keyed split, not a plain one: ${JSON.stringify(start.body)}`)
  assert.match(start.path, /expressions=true/)
  assert.match(start.path, /arms=true/)
}

/**
 * A keyed bust with the expressions and arms asked for, answered by the
 * portrait's plain split running elsewhere; the next start is the page's own.
 */
async function followPlain(end: () => unknown, onPreflight: Preflight = () => new Promise(() => {})) {
  const drawn: string[] = []
  const drawings = {
    expressions: async () => { drawn.push('expressions') },
    arms: async () => { drawn.push('arms') },
  }
  const server = serve({
    poll: (polls) => followed(polls, end),
    refuseStart: () => (server.starts.length === 1 ? otherRunning('plain1') : null),
  })
  await open(onPreflight, drawings)
  await click(merope.rigModeBustEnhanced)
  assert.ok(armsBox().checked, 'the arms are asked for')
  await click(merope.rigEnhanceGenerate)
  await pass(1)
  assert.ok(text().includes(merope.rigJobFollowingOther), `it says it follows another job: ${text()}`)
  assert.ok(!armsBox().checked, 'while it runs, the box shows what that job makes: no arms')
  return { server, drawn }
}

it('a split that follows a job made with other choices imports it as made, draws nothing of its own, then gives the user their choices back', async () => {
  const preflighted: Array<{ aiExpressions: boolean; armVariants: boolean }> = []
  const { server, drawn } = await followPlain(
    () => ({ jobId: 'plain1', stage: 'done', phase: 'plain', done: 1, total: 1, seconds: 40, asked: plainAsked }),
    async (_file, _stage, _signal, options) => {
      preflighted.push(options)
      return { partCount: 1, report: { score: 1, issues: [] }, prepared: { reconciliation: null, source: {} }, partSearch: null }
    },
  )
  await pass(4)
  assert.deepEqual(preflighted, [{ aiExpressions: false, armVariants: false, makeFiner: true }], 'with what that job was asked to carry')
  assert.deepEqual(drawn, [], 'none of the page\'s own paid drawings began for a job that leaves them out')
  assert.ok(text().includes(merope.motionPsdCommit), `its result is shown: ${text()}`)
  // The boxes say what Start sends; the notice says what this result was made with.
  assert.ok(armsBox().checked, 'its result in, the boxes are the user\'s own again')
  assert.ok(
    text().includes(merope.rigJobFollowedResult.replace('{made}', merope.rigJobMadePlain)),
    `the result told as made with a plain split: ${text()}`,
  )
  const start = button(merope.rigEnhanceGenerate)
  assert.ok(start && !start.disabled, 'Start is offered for the choices shown')
  await click(merope.rigEnhanceGenerate)
  await pass(2)
  assert.equal(server.starts.length, 2)
  assertOwnStart(server.starts[1])
  assert.deepEqual(drawn.sort(), ['arms', 'expressions'], 'its drawings begin once the start is its own')
})

const preflightDone = async () => ({ partCount: 1, report: { score: 1, issues: [] }, prepared: { reconciliation: null, source: {} }, partSearch: null })
const plainDone = () => ({ jobId: 'plain1', stage: 'done', phase: 'plain', done: 1, total: 1, seconds: 40, asked: plainAsked })
const followedNotice = () => merope.rigJobFollowedResult.replace('{made}', merope.rigJobMadePlain)

/** A PSD chosen in the panel's own file input, as a user uploads one. */
async function upload() {
  const input = dom.window.document.querySelector('input[type="file"][accept^=".psd"]') as HTMLInputElement
  const file = new dom.window.File([new Uint8Array([1])], 'own.psd')
  Object.defineProperty(input, 'files', { configurable: true, value: [file] })
  await act(async () => { input.dispatchEvent(new dom.window.Event('change', { bubbles: true })) })
}

it('a followed result put in is no longer told as made elsewhere', async () => {
  await followPlain(plainDone, preflightDone)
  await pass(4)
  assert.ok(text().includes(followedNotice()), `told while in the preflight: ${text()}`)
  await click(merope.motionPsdCommit)
  await pass(1)
  assert.ok(!text().includes(followedNotice()), `not told once put in: ${text()}`)
  assert.ok(!text().includes(merope.rigJobMadeUnknown), 'nor told as made with choices not reported')
})

it('a PSD uploaded over a followed result, and its preflight cancelled, leaves no notice of the followed one', async () => {
  let uploads = 0
  await followPlain(plainDone, (file) => (file.name === 'own.psd' ? (uploads++, new Promise(() => {})) : preflightDone()))
  await pass(4)
  assert.ok(text().includes(followedNotice()))
  await upload()
  await pass(1)
  assert.equal(uploads, 1, 'the upload is preflighted')
  assert.ok(!text().includes(followedNotice()), `not told once another PSD is preflighted: ${text()}`)
  await click(merope.motionSeeThroughTokenCancel)
  await pass(1)
  assert.ok(!text().includes(followedNotice()), `nor once that preflight is cancelled: ${text()}`)
  assert.ok(!text().includes(merope.rigJobMadeUnknown))
})

it('a followed kept job is told as loaded as it was, with what it is imported with: expressions asked but none to put on are left out', async () => {
  const preflighted: Array<{ aiExpressions: boolean; armVariants: boolean }> = []
  const keptAsked = { head: false, body: false, plain: false, fromArchive: { id: 'a1', refit: false }, expressions: true, arms: true }
  const server = serve({
    poll: (polls) => (polls < 4
      ? { ...running('kept1'), asked: keptAsked }
      : { jobId: 'kept1', stage: 'done', done: 1, total: 1, seconds: 5, asked: keptAsked }),
    refuseStart: () => (server.starts.length === 1 ? otherRunning('kept1') : null),
  })
  const drawn: string[] = []
  await open(async (_file, _stage, _signal, options) => {
    preflighted.push(options)
    return preflightDone()
  }, { expressions: async () => { drawn.push('expressions') }, arms: async () => { drawn.push('arms') } })
  await startEnhancing()
  await pass(4)
  // No expressions are made for this portrait yet: the preflight takes the arms only.
  assert.deepEqual(preflighted, [{ aiExpressions: false, armVariants: true, makeFiner: true }])
  const told = merope.rigJobFollowedResultWith.replace('{made}', merope.rigJobMadeKept).replace('{extras}', merope.rigJobImportedArms)
  assert.ok(text().includes(told), `${told} in: ${text()}`)
  assert.ok(!text().includes(merope.rigJobImportedExpressions), 'the expressions it asked for are not said to go in')
  assert.deepEqual(drawn, [], 'none of the page\'s own drawings for a followed job')
})

for (const [kind, end, notice] of [
  ['failed', () => ({ jobId: 'plain1', stage: 'failed', phase: 'plain', error: { error: 'Upstream', code: 'see_through_upstream_failed' } }), merope.rigJobFollowedFailed],
  ['cancelled elsewhere', () => cancelledStatus, merope.rigJobFollowedCancelled],
  ['lost', () => gone(), merope.rigJobFollowedLost],
] as const) {
  it(`a followed job that ${kind} is told as the job this page followed, and the user's choices are back`, async () => {
    const { server, drawn } = await followPlain(end)
    await pass(4)
    assert.ok(text().includes(notice), `${notice} in: ${text()}`)
    assert.ok(!text().includes(merope.rigJobCancelled) || notice === merope.rigJobCancelled, 'not told as a cancel of this user\'s')
    assert.ok(armsBox().checked, 'the boxes are the user\'s own again')
    assert.deepEqual(drawn, [])
    const retry = kind === 'lost' ? merope.rigJobRetry : merope.rigEnhanceGenerate
    await click(retry)
    await pass(2)
    assert.equal(server.starts.length, 2, 'the next start sends the user\'s choices')
    assertOwnStart(server.starts[1])
  })
}

it('cancelling a followed job says it was started elsewhere', async () => {
  serve({
    poll: () => ({ ...running('plain1'), phase: 'plain', asked: plainAsked }),
    cancel: () => running('plain1'),
    refuseStart: () => otherRunning('plain1'),
  })
  await open()
  await startEnhancing()
  await pass(1)
  await click(merope.rigJobCancel)
  assert.deepEqual(confirms, [merope.rigJobCancelFollowedConfirm])
})

it('a start the server refuses begins none of the page\'s own paid drawings', async () => {
  const drawn: string[] = []
  serve({ poll: () => running(), refuseStart: () => new ApiError('Forbidden', 403) })
  await open(undefined, { expressions: async () => { drawn.push('expressions') }, arms: async () => { drawn.push('arms') } })
  await startEnhancing()
  await pass(2)
  assert.deepEqual(drawn, [])
})

it('a start whose answer was lost and that finds the portrait\'s job asked another way follows it as such', async () => {
  const drawn: string[] = []
  const spec: Parameters<typeof serve>[0] = {
    poll: () => ({ ...running('plain1'), phase: 'plain', asked: plainAsked }),
    // No answer to the start: the page looks for the job it may have made.
    refuseStart: () => new ApiError('Bad Gateway', 502),
  }
  serve(spec)
  await open(undefined, {
    expressions: async () => { drawn.push('expressions') },
    arms: async () => { drawn.push('arms') },
  })
  // What the server has for the portrait is another tab's plain split.
  spec.pickUp = { ...running('plain1'), phase: 'plain', asked: plainAsked, sourceMasterAssetId: PORTRAIT, outfitId: null }
  await click(merope.rigModeBustEnhanced)
  await click(merope.rigEnhanceGenerate)
  await pass(3)
  assert.ok(text().includes(merope.rigJobFollowingOther), `followed as asked another way: ${text()}`)
  assert.ok(!armsBox().checked, 'the boxes show that job')
  assert.deepEqual(drawn, [], 'no drawings of the page\'s own for it')
})

it('another portrait while following lets the followed job go', async () => {
  serve({
    poll: () => ({ ...running('plain1'), phase: 'plain', asked: plainAsked }),
    refuseStart: () => otherRunning('plain1'),
  })
  await open()
  await click(merope.rigModeBustEnhanced)
  await click(merope.rigEnhanceGenerate)
  await pass(1)
  assert.ok(text().includes(merope.rigJobFollowingOther))
  await act(async () => root?.render(createElement(Harness, { onPreflight: () => new Promise(() => {}), portrait: '/media/assets/c/d.png' })))
  await pass(1)
  assert.ok(!text().includes(merope.rigJobFollowingOther))
})

it('a portrait that loads after the page opened still gets the expressions and gestures drawn', async () => {
  const drawn: string[] = []
  const drawings = {
    expressions: async () => { drawn.push('expressions') },
    arms: async () => { drawn.push('arms') },
  }
  const server = serve({ poll: () => running() })
  mock.timers.enable({ apis: ['setTimeout'] })
  root = createRoot(dom.window.document.getElementById('root'))
  const onPreflight: Preflight = () => new Promise(() => {})
  // As the site opens: no portrait yet, so nothing to draw on is offered.
  await act(async () => root?.render(createElement(Harness, { onPreflight, portrait: '' })))
  await pass(1)
  await act(async () => root?.render(createElement(Harness, { onPreflight, drawings })))
  await click(merope.rigModeBustEnhanced)
  assert.ok(armsBox().checked, 'gestures are chosen unless the user says otherwise')
  await click(merope.rigEnhanceGenerate)
  await pass(1)
  assert.deepEqual(drawn, ['expressions', 'arms'])
  assert.match(server.starts[0].path, /\?expressions=true&arms=true$/, 'and the job is told of them')
})

it('gestures unticked are neither drawn nor asked of the job', async () => {
  const drawn: string[] = []
  const server = serve({ poll: () => running() })
  await open(undefined, { expressions: async () => { drawn.push('expressions') }, arms: async () => { drawn.push('arms') } })
  await click(merope.rigModeBustEnhanced)
  await act(async () => armsBox().click())
  await click(merope.rigEnhanceGenerate)
  await pass(1)
  assert.deepEqual(drawn, ['expressions'])
  assert.match(server.starts[0].path, /\?expressions=true&arms=false$/)
})

it('a standing figure, which has no redrawn expressions, asks for none', async () => {
  const server = serve({ poll: () => running() })
  await open(undefined, { arms: async () => {} })
  await startEnhancing()
  assert.match(server.starts[0].path, /\?expressions=false&arms=true$/)
})

it('a kept package put in again draws nothing, and goes in with the drawings there are', async () => {
  for (const label of [merope.turnArchiveLoad, merope.turnArchiveRefit]) {
    const drawn: string[] = []
    const preflighted: unknown[] = []
    serve({
      poll: (polls) => (polls < 2 ? running() : { jobId: 'job1', stage: 'done', done: 4, total: 4, seconds: 60 }),
      archives: [keptOf(1)],
    })
    await open(async (_file, _stage, _signal, options) => {
      preflighted.push(options)
      return preflightDone()
    }, { expressions: async () => { drawn.push('expressions') }, arms: async () => { drawn.push('arms') } })
    await click(merope.rigModeBustEnhanced)
    await pass(1)
    await click(label)
    await pass(5)
    assert.deepEqual(drawn, [], `${label}: said to generate nothing`)
    // No expressions are made for this portrait yet: none are said to go in.
    assert.deepEqual(preflighted, [{ aiExpressions: false, armVariants: true, makeFiner: true }])
    await act(async () => root?.unmount())
    root = null
    mock.timers.reset()
    mock.restoreAll()
  }
})

it('a kept package put in again waits for drawings asked for before', async () => {
  let settle = () => {}
  const settled = new Promise<void>((resolve) => { settle = resolve })
  let preflights = 0
  serve({
    poll: (polls) => (polls < 2 ? running() : { jobId: 'job1', stage: 'done', done: 4, total: 4, seconds: 60 }),
    archives: [keptOf(1)],
  })
  await open(async () => {
    preflights += 1
    return preflightDone()
  }, { arms: async () => {}, armsSettled: () => settled })
  await click(merope.rigModeBustEnhanced)
  await pass(1)
  await click(merope.turnArchiveLoad)
  await pass(5)
  assert.equal(preflights, 0, 'the gestures are still being drawn')
  settle()
  await pass(1)
  assert.equal(preflights, 1)
})

it('after a picked-up job that left the expressions out ended, a start draws them all the same', async () => {
  const drawn: string[] = []
  let started = false
  const server = serve({
    pickUp: { ...running('plain1'), phase: 'plain', asked: plainAsked, sourceMasterAssetId: PORTRAIT, outfitId: null },
    poll: () => (started ? running() : gone()),
  })
  await open(undefined, { expressions: async () => { drawn.push('expressions') }, arms: async () => { drawn.push('arms') } })
  await pass(3)
  assert.ok(text().includes(merope.rigJobLostTitle), text())
  assert.ok(!armsBox().checked, 'the gestures have a box, and it shows what that job was asked')
  started = true
  await click(merope.rigEnhanceGenerate)
  await pass(1)
  assert.deepEqual(drawn, ['expressions'])
  assert.ok(!(server.starts[0].body as Record<string, unknown>).plain, 'its turn is keyed too')
  assert.match(server.starts[0].path, /\?expressions=true&arms=false$/)
})

it('a job of the page\'s own whose first status is failed begins none of its paid drawings', async () => {
  const drawn: string[] = []
  serve({ poll: () => ({ jobId: 'job1', stage: 'failed', phase: 'bust', error: { error: 'Upstream', code: 'see_through_upstream_failed' } }) })
  await open(undefined, { expressions: async () => { drawn.push('expressions') }, arms: async () => { drawn.push('arms') } })
  await startEnhancing()
  await pass(2)
  assert.deepEqual(drawn, [])
})

it('the page\'s own job found after a lost answer is not followed, and its drawings begin', async () => {
  const drawn: string[] = []
  // Asked as this page asks: a keyed bust with the expressions and arms on it.
  const own = { head: true, body: false, plain: false, fromArchive: null, expressions: true, arms: true }
  const spec: Parameters<typeof serve>[0] = {
    poll: () => ({ ...running('job1'), asked: own }),
    refuseStart: () => new ApiError('Bad Gateway', 502),
  }
  serve(spec)
  await open(undefined, {
    expressions: async () => { drawn.push('expressions') },
    arms: async () => { drawn.push('arms') },
  })
  spec.pickUp = { ...running('job1'), asked: own, sourceMasterAssetId: PORTRAIT, outfitId: null }
  await click(merope.rigModeBustEnhanced)
  await click(merope.rigEnhanceGenerate)
  await pass(3)
  assert.ok(!text().includes(merope.rigJobFollowingOther), `not told as followed: ${text()}`)
  assert.ok(armsBox().checked)
  assert.deepEqual(drawn.sort(), ['arms', 'expressions'], 'its own drawings begin')
})

const donePoll = (polls: number) => (polls < 2 ? running() : { jobId: 'job1', stage: 'done', done: 4, total: 4, seconds: 60 })
/** A preflight's result with what is told of her own eyes and mouth. */
function preflightWith(ownFace?: object) {
  return { partCount: 1, report: { score: 1, issues: [] }, prepared: { reconciliation: null, source: {}, ownFace }, partSearch: null }
}
/** "ee" tried twice, and of use neither time. */
const twice = [0, 1].map((attempt) => ({ part: 'ee', drawing: 'ee', attempt, faults: ['misplaced'] }))
/** Tells the page that her own eyes and mouth are being drawn. */
function nowDrawing(onStage: unknown) {
  return (onStage as (event: object) => void)({ stage: 'pack-atlas', status: 'started', drawing: 'own-face' })
}

it('an enhanced import says that hers are being drawn, and can be cancelled while they are', async () => {
  let drawing: AbortSignal | undefined
  serve({ poll: donePoll })
  await open((_file, onStage, signal) => {
    drawing = signal
    nowDrawing(onStage)
    return new Promise((_, reject) => signal.addEventListener('abort', () => reject(signal.reason)))
  })
  await click(merope.rigModeBustEnhanced)
  await click(merope.rigEnhanceGenerate)
  assert.equal(button(merope.motionSeeThroughTokenCancel), undefined, 'the split has a cancel of its own')
  await pass(5)
  assert.ok(text().includes(merope.rigOwnFaceDrawing), text())
  await click(merope.motionSeeThroughTokenCancel)
  await pass(1)
  assert.equal(drawing?.aborted, true)
  assert.ok(!text().includes(merope.rigOwnFaceDrawing), text())
  assert.equal(button(merope.motionSeeThroughTokenCancel), undefined)
  assert.ok(!text().includes(merope.motionPsdCommit), 'nothing to put in')
  assert.deepEqual(toasts, [], 'a cancel is not an error')
  assert.equal(button(merope.rigEnhanceGenerate)?.disabled, false, 'another can be started')
})

it('a split\'s import says that the portrait is being enlarged while it waits for that', async () => {
  let next: () => void = () => {}
  serve({ poll: donePoll })
  await open((_file, onStage) => {
    const tell = onStage as (event: object) => void
    tell({ stage: 'validate-source', status: 'started', drawing: 'finer-picture' })
    next = () => tell({ stage: 'validate-source', status: 'started' })
    return new Promise(() => {})
  })
  await startEnhancing()
  await pass(5)
  assert.ok(text().includes(merope.rigFinerPictureMaking), text())
  await act(async () => next())
  assert.ok(!text().includes(merope.rigFinerPictureMaking), text())
})

it('painting that a figure not made fine would lose is said before it goes in', async () => {
  for (const losesPainting of [true, undefined]) {
    const preflight = preflightWith(undefined)
    serve({ poll: donePoll })
    await open(async () => ({ ...preflight, prepared: { ...preflight.prepared, losesPainting } }))
    await startEnhancing()
    await pass(5)
    assert.ok(text().includes(merope.motionPsdCommit), text())
    assert.equal(text().includes(merope.rigFinePaintingLost), losesPainting === true)
    await act(async () => root?.unmount())
    root = null
    mock.timers.reset()
  }
})

it('what became of hers is said beside the figure that goes in without them', async () => {
  const notes = [merope.rigOwnFaceMissed, merope.rigOwnFaceDailyLimit, merope.rigOwnFaceStuck]
  for (const [ownFace, said] of [
    // As many as may be were drawn today: a new one would be refused too.
    [{ eyes: true, mouth: false, asked: 3, checks: twice, limited: true }, merope.rigOwnFaceDailyLimit],
    [undefined, null],
    [{ eyes: true, mouth: true, asked: 2 }, null],
    [{ eyes: false, mouth: false, asked: 0 }, null],
    [{ eyes: false, mouth: false, asked: 2 }, merope.rigOwnFaceMissed],
    [{ eyes: true, mouth: false, asked: 2, limited: true }, merope.rigOwnFaceDailyLimit],
    [{ eyes: true, mouth: false, asked: 3, checks: twice }, merope.rigOwnFaceStuck],
  ] as const) {
    serve({ poll: donePoll })
    await open(async () => preflightWith(ownFace))
    await startEnhancing()
    await pass(5)
    assert.ok(text().includes(merope.motionPsdCommit), text())
    assert.deepEqual(notes.filter((note) => text().includes(note)), said ? [said] : [])
    assert.equal(Boolean(button(merope.rigOwnFaceRedraw)), said === merope.rigOwnFaceStuck)
    await act(async () => root?.unmount())
    root = null
    mock.timers.reset()
    mock.restoreAll()
  }
})

it('drawings neither of which could be used are made anew only when asked, told first that it is paid for', async () => {
  const redrawn: unknown[] = []
  serve({ poll: donePoll })
  await open(async (_file, _onStage, _signal, options) => {
    redrawn.push(options.redrawOwnFace)
    return preflightWith(redrawn.length === 1 ? { eyes: true, mouth: false, asked: 3, checks: twice } : { eyes: true, mouth: true, asked: 2 })
  })
  await startEnhancing()
  await pass(5)
  assert.deepEqual(redrawn, [undefined])
  await click(merope.rigOwnFaceRedraw)
  await pass(1)
  assert.deepEqual(confirms, [merope.rigOwnFaceRedrawConfirm])
  assert.deepEqual(redrawn, [undefined, ['ee']])
  assert.equal(button(merope.rigOwnFaceRedraw), undefined, 'they went in')
})

it('drawn anew, the figure keeps the expressions and gestures it was made with', async () => {
  const preflighted: unknown[] = []
  serve({ poll: donePoll })
  await open(async (_file, _onStage, _signal, options) => {
    preflighted.push(options)
    return preflightWith({ eyes: true, mouth: false, asked: 3, checks: twice })
  }, { expressions: async () => {}, arms: async () => {} })
  await startEnhancing()
  await pass(5)
  await click(merope.rigOwnFaceRedraw)
  await pass(1)
  assert.deepEqual(preflighted, [
    { aiExpressions: true, armVariants: true, makeFiner: true },
    // Made again, it takes the finer picture there is.
    { aiExpressions: true, armVariants: true, redrawOwnFace: ['ee'] },
  ])
})

it('nothing is drawn anew while the figure is being put in', async () => {
  serve({ poll: donePoll })
  await open(async () => preflightWith({ eyes: true, mouth: false, asked: 3, checks: twice }), undefined, () => new Promise(() => {}))
  await startEnhancing()
  await pass(5)
  assert.equal(button(merope.rigOwnFaceRedraw)?.disabled, false)
  await click(merope.motionPsdCommit)
  assert.equal(button(merope.rigOwnFaceRedraw)?.disabled, true)
})
