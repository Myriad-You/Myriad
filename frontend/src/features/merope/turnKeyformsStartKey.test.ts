import assert from 'node:assert/strict'
import { after, before, it } from 'node:test'

type StartKeys = typeof import('./turnKeyformsStartKey')

/** The module as a page loaded afresh has it: a reload keeps sessionStorage and nothing else. */
let loads = 0
const page = () => import(`./turnKeyformsStartKey.ts?page=${++loads}`) as Promise<StartKeys>

const store = new Map<string, string>()
const prior = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage')
before(() => {
  Object.defineProperty(globalThis, 'sessionStorage', {
    configurable: true,
    value: {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => store.set(key, value),
      removeItem: (key: string) => store.delete(key),
    },
  })
})
after(() => {
  if (prior) Object.defineProperty(globalThis, 'sessionStorage', prior)
  else Reflect.deleteProperty(globalThis, 'sessionStorage')
})

it('a start still unanswered keeps its key across a reload; one answered lets it go', async () => {
  const first = await page()
  const key = first.startKeyFor('bust')
  assert.equal(first.startKeyFor('bust'), key, 'pressed again before an answer')
  assert.notEqual(first.startKeyFor('figure'), key, 'other choices, another key')
  const reloaded = await page()
  assert.equal(reloaded.startKeyFor('bust'), key, 'the same start after a reload')
  reloaded.startAnswered('bust', 'some other key')
  assert.equal(reloaded.startKeyFor('bust'), key, 'only its own answer lets the key go')
  reloaded.startAnswered('bust', key)
  const later = await page()
  assert.notEqual(later.startKeyFor('bust'), key, 'answered: the next press is a new start')
})
