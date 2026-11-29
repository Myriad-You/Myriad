import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { after, before, it } from 'node:test'
import { useSessionChoice } from './sessionChoice'

const require = createRequire(import.meta.url)
const { JSDOM } = require(require.resolve('jsdom', { paths: [require.resolve('isomorphic-dompurify')] }))
const dom = new JSDOM('<div id="root"></div>', { url: 'http://localhost/' })
const prior = new Map<string, PropertyDescriptor | undefined>()
before(() => {
  for (const [key, value] of Object.entries({ window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })) {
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

type Tab = 'overview' | 'wardrobe'
const isTab = (value: string): value is Tab => value === 'overview' || value === 'wardrobe'
let choose: ((value: Tab | null) => void) | null = null
function Tabs() {
  const [tab, setTab] = useSessionChoice<Tab>('test.tab', isTab)
  choose = setTab
  return createElement('span', null, tab ?? 'none')
}

async function mounted() {
  const root = createRoot(dom.window.document.getElementById('root'))
  await act(async () => root.render(createElement(Tabs)))
  return root
}

it('a tab chosen is where the page opens again after a remount or reload, until it is cleared', async () => {
  const text = () => dom.window.document.getElementById('root')?.textContent
  let root = await mounted()
  assert.equal(text(), 'none')
  await act(async () => choose?.('wardrobe'))
  assert.equal(text(), 'wardrobe')
  // The page goes (a job ends after a full reload): it comes back on the same tab.
  await act(async () => root.unmount())
  root = await mounted()
  assert.equal(text(), 'wardrobe')
  // A value stored that is no tab is no choice.
  await act(async () => root.unmount())
  dom.window.sessionStorage.setItem('test.tab', 'elsewhere')
  root = await mounted()
  assert.equal(text(), 'none')
  await act(async () => choose?.('wardrobe'))
  await act(async () => choose?.(null))
  await act(async () => root.unmount())
  root = await mounted()
  assert.equal(text(), 'none')
  await act(async () => root.unmount())
})
