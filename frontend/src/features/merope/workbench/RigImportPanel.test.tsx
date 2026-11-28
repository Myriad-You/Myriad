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

export function Harness({ onPreflight }) {
  const input = { sourceMasterAssetId: ${JSON.stringify(PORTRAIT)} }
  const rig = useRigImport({
    sourceMasterAssetId: input.sourceMasterAssetId,
    seeThroughTokenConfigured: true,
    onSaveSeeThroughToken: async () => {},
    onDecomposeRigPsd: (onStatus, signal, fromArchive, _parts, beside) =>
      decomposeWithTurnKeyforms(input, { fromArchive, beside, onStatus, signal }),
    onResumeRigPsd: (onStatus, signal) => resumeTurnKeyforms(input, { onStatus, signal }),
    onPreflightRigPsd: onPreflight,
    onCommitRigPsd: async () => ({ partCount: 1, score: 1 }),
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

async function harness(): Promise<(props: { onPreflight: (file: File) => Promise<unknown> }) => ReactNode> {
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
  const module = { exports: {} as { Harness: (props: { onPreflight: (file: File) => Promise<unknown> }) => ReactNode; SettingsButton: unknown } }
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
}

function serve(server: Server) {
  const starts: Array<{ path: string; key: string | undefined }> = []
  const cancels: string[] = []
  let polls = 0
  mock.method(apiService, 'post', async (path: string, _body: unknown, options?: ApiRequestOptions) => {
    if (path.endsWith('/cancel')) {
      cancels.push(path)
      return server.cancel?.()
    }
    starts.push({ path, key: (options?.headers as Record<string, string> | undefined)?.['Idempotency-Key'] })
    const refused = server.refuseStart?.()
    if (refused) throw refused
    return { jobId: `job${starts.length}` }
  })
  mock.method(apiService, 'get', async (path: string) => {
    if (path.endsWith('/see-through/turn-keyforms')) return { job: server.pickUp ?? null }
    if (path.endsWith('/see-through/turn-archives')) return { archives: [], keepPerMaster: 2 }
    if (path.endsWith('/psd')) return new Blob([new Uint8Array([1])])
    if (path.endsWith('/keyforms')) return {}
    if (/\/turn-keyforms\/[^/]+$/.test(path)) return server.poll(++polls)
    return {}
  })
  return { starts, cancels, polls: () => polls }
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

async function open(onPreflight: (file: File) => Promise<unknown> = () => new Promise(() => {})) {
  mock.timers.enable({ apis: ['setTimeout'] })
  root = createRoot(dom.window.document.getElementById('root'))
  await act(async () => root?.render(createElement(Harness, { onPreflight })))
  await pass(1)
}

async function startEnhancing() {
  await click(merope.rigModeBustEnhanced)
  await click(merope.rigEnhanceGenerate)
  await pass(1)
}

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

it('start again, as the start, needs a part chosen', async () => {
  serve({ poll: gone })
  await open()
  await startEnhancing()
  assert.ok(button(merope.rigJobRetry) && !button(merope.rigJobRetry)?.disabled)
  await act(async () => (dom.window.document.querySelector(`input[aria-label="${merope.rigEnhanceTurn}"]`) as HTMLInputElement).click())
  assert.ok(button(merope.rigJobRetry)?.disabled, 'nothing ticked: nothing to start')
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

it('a start that follows the portrait\'s job made with other choices says so, and takes what that job was asked', async () => {
  const otherRunning = new ApiError('Turn keys of this portrait are being made another way', 409, 'turn_keyforms_other_running', undefined, undefined, {
    error: 'Turn keys of this portrait are being made another way',
    code: 'turn_keyforms_other_running',
    jobId: 'plain1',
  })
  // Another tab's plain split: no turn keyed.
  const asked = { head: false, body: false, plain: true, fromArchive: null, expressions: false, arms: false }
  const preflighted: File[] = []
  serve({
    poll: (polls) => (polls < 3
      ? { ...running('plain1'), phase: 'plain', asked }
      : { jobId: 'plain1', stage: 'done', phase: 'plain', done: 1, total: 1, seconds: 40, asked }),
    refuseStart: () => otherRunning,
  })
  await open(async (file) => {
    preflighted.push(file)
    return new Promise(() => {})
  })
  const turn = () => dom.window.document.querySelector(`input[aria-label="${merope.rigEnhanceTurn}"]`) as HTMLInputElement
  await click(merope.rigModeBustEnhanced)
  assert.ok(turn().checked, 'the keyed bust is asked for')
  await click(merope.rigEnhanceGenerate)
  await pass(2)
  assert.ok(text().includes(merope.rigJobFollowingOther), `it says it follows another job: ${text()}`)
  assert.ok(!turn().checked, 'the boxes show what that job makes: no turn keys')
  await pass(4)
  assert.equal(preflighted.length, 1, 'its result goes on to the preflight')
  assert.ok(text().includes(merope.rigJobFollowingOther), 'the notice stays with its result')
})
