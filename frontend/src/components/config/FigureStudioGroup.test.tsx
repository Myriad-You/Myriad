import type { ReactNode } from 'react'
import type { FigureStudioKey } from '../../services/agent/agentApi'
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import test from 'node:test'
import { compileFunction } from 'node:vm'
import zh from '../../i18n/config.zh-CN.json'

const require = createRequire(import.meta.url)
const { JSDOM } = require(
  require.resolve('jsdom', { paths: [require.resolve('isomorphic-dompurify')] }),
)
const { build } = createRequire(import.meta.resolve('tsx/package.json'))('esbuild')

const TOKEN = `mfs_${'0a'.repeat(32)}`

class ApiError extends Error {
  constructor(readonly code: string) {
    super(code)
  }
}

interface Item {
  id: string
  title: string
  actions: { key: string; onClick: () => void }[]
}

/** The group on a site that answers as `api` says, its settings controls stood in for. */
async function mount(api: { full?: boolean; down?: boolean } = {}) {
  const dom = new JSDOM('<div id="root"></div>', { url: 'https://site.example/config' })
  const globals = {
    window: dom.window,
    document: dom.window.document,
    IS_REACT_ACT_ENVIRONMENT: true,
  }
  const previous = new Map(
    Object.keys(globals).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]),
  )
  for (const [key, value] of Object.entries(globals)) {
    Object.defineProperty(globalThis, key, { configurable: true, value })
  }
  const { act, createElement: h } = require('react') as typeof import('react')
  const { createRoot } = require('react-dom/client') as typeof import('react-dom/client')
  const bundle = await build({
    entryPoints: [new URL('./FigureStudioGroup.tsx', import.meta.url).pathname],
    bundle: true,
    write: false,
    platform: 'node',
    format: 'cjs',
    packages: 'external',
    define: { 'import.meta.env': '{}' },
    loader: { '.css': 'empty' },
    plugins: [
      {
        name: 'boundaries',
        setup(builder) {
          builder.onResolve(
            {
              filter:
                /(@lib\/icons|contexts\/I18nContext|services\/agent|services\/api|utils\/toastManager|utils\/userFacingError|\/settings)$/,
            },
            ({ path }) => ({ path, external: true }),
          )
        },
      },
    ],
  })

  let keys: FigureStudioKey[] = []
  const toasts: string[] = []
  const listed = () => ({ keys, limit: 10 })
  const stand: Record<string, unknown> = {
    'I18nContext': {
      useConfigI18n: () => ({
        t: { config: zh, common: { cancel: '取消', loading: '加载中...' } },
        locale: 'zh-CN',
        format: (text: string, values: Record<string, string | number>) =>
          text.replace(/\{(\w+)\}/g, (_, key: string) => String(values[key] ?? '')),
      }),
    },
    'services/agent': {
      agentService: {
        listFigureStudioKeys: async () => {
          if (api.down) throw new Error('down')
          return listed()
        },
        addFigureStudioKey: async (name: string) => {
          if (api.full) throw new ApiError('figure_studio_key_limit')
          const key = { id: 'fsk_1', name, tokenHint: 'mfs_0a0a0a0a', createdAt: '2026-12-21T00:00:00Z', lastUsedAt: null }
          keys = [key]
          return { key, token: TOKEN }
        },
        removeFigureStudioKey: async () => {
          keys = []
          return listed()
        },
      },
    },
    'services/api': { ApiError },
    'toastManager': { showStickyToast: ({ message }: { message: string }) => toasts.push(message) },
    // As the real one: what the server said comes before the page's own words.
    'userFacingError': { userFacingError: (error: Error, fallback: string) => `${error.message} · ${fallback}` },
    '/settings': {
      SettingGroup: ({ children }: { children: ReactNode }) => h('section', null, children),
      InfoActionCard: ({ fields, children }: { fields: { key: string; value: ReactNode }[]; children: ReactNode }) =>
        h('div', { 'data-card': '' }, fields.map(field => h('b', { key: field.key }, field.value)), children),
      InputItem: ({ value, onChange }: { value: string; onChange: (value: string) => void }) =>
        h('input', { value, onChange: (event: { target: { value: string } }) => onChange(event.target.value) }),
      ManagedList: ({ form, items, emptyText }: { form: ReactNode; items: Item[]; emptyText: string }) =>
        h('div', null, form, items.length === 0
          ? h('p', { 'data-empty': '' }, emptyText)
          : items.map(item => h('button', { 'key': item.id, 'data-remove': '', 'onClick': item.actions[0].onClick }, item.title))),
      SettingsButton: ({ children, onClick, disabled }: { children: ReactNode; onClick: () => void; disabled: boolean }) =>
        h('button', { 'data-add': '', onClick, disabled }, children),
    },
    '@lib/icons': { LuPalette: () => null, LuPlus: () => null },
  }
  const mod = { exports: {} as typeof import('./FigureStudioGroup') }
  compileFunction(bundle.outputFiles[0].text, ['require', 'module', 'exports'])(
    (path: string) => {
      const found = Object.keys(stand).find(end => path.endsWith(end))
      return found ? stand[found] : require(path)
    },
    mod,
    mod.exports,
  )
  const container = dom.window.document.getElementById('root')!
  const root = createRoot(container)
  const settle = (work: () => void) =>
    act(async () => {
      work()
      await new Promise(resolve => setTimeout(resolve, 0))
    })
  await settle(() => root.render(h(mod.exports.FigureStudioGroup)))
  const click = (selector: string) =>
    settle(() => (container.querySelector(selector) as HTMLButtonElement).click())
  return {
    toasts,
    text: (selector: string) => container.querySelector(selector)?.textContent ?? null,
    click,
    add: async (name: string) => {
      const input = container.querySelector('input') as HTMLInputElement
      const setter = Object.getOwnPropertyDescriptor(dom.window.HTMLInputElement.prototype, 'value')!.set!
      await settle(() => {
        setter.call(input, name)
        input.dispatchEvent(new dom.window.Event('input', { bubbles: true }))
      })
      await click('[data-add]')
    },
    cleanup: async () => {
      await act(async () => root.unmount())
      for (const [key, descriptor] of previous) {
        if (descriptor) Object.defineProperty(globalThis, key, descriptor)
        else delete (globalThis as Record<string, unknown>)[key]
      }
    },
  }
}

test('a connection code is this site and its key, and goes when its connection is removed', async () => {
  const page = await mount()
  try {
    assert.equal(page.text('[data-empty]'), zh.figureStudioEmpty)
    await page.add('  Mac  ')
    assert.equal(page.text('[data-card] b'), `https://site.example#${TOKEN}`)
    assert.equal(page.text('[data-remove]'), 'Mac')
    await page.click('[data-remove]')
    assert.equal(page.text('[data-card]'), null, 'a code that opens nothing is not left to copy')
    assert.deepEqual(page.toasts, [])
  } finally {
    await page.cleanup()
  }
})

test('a full list is told in the page\'s own words alone', async () => {
  const page = await mount({ full: true })
  try {
    await page.add('Mac')
    assert.deepEqual(page.toasts, [zh.figureStudioLimit.replace('{n}', '10')])
    assert.equal(page.text('[data-card]'), null)
  } finally {
    await page.cleanup()
  }
})

test('a list that could not be read is not taken for an empty one', async () => {
  const page = await mount({ down: true })
  try {
    assert.equal(page.text('[data-empty]'), zh.figureStudioLoadFailed)
    assert.equal(page.toasts.length, 1)
  } finally {
    await page.cleanup()
  }
})
