import assert from 'node:assert/strict'
import { after, before, beforeEach, it } from 'node:test'

type StartKeys = typeof import('./turnKeyformsStartKey')

/** The module as a page loaded afresh has it: a reload keeps sessionStorage and nothing else. */
let loads = 0
const page = () => import(`./turnKeyformsStartKey.ts?page=${++loads}`) as Promise<StartKeys>

const store = new Map<string, string>()
/** Whether the storage refuses writes, as a full or locked-down one does. */
let refusing = false
const prior = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage')
before(() => {
  Object.defineProperty(globalThis, 'sessionStorage', {
    configurable: true,
    value: {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => {
        if (refusing) throw new DOMException('Quota exceeded', 'QuotaExceededError')
        store.set(key, value)
      },
      removeItem: (key: string) => store.delete(key),
    },
  })
})
beforeEach(() => {
  store.clear()
  refusing = false
})
after(() => {
  if (prior) Object.defineProperty(globalThis, 'sessionStorage', prior)
  else Reflect.deleteProperty(globalThis, 'sessionStorage')
})

it('a start still unanswered keeps its key across a reload; one answered lets it go', async () => {
  const first = await page()
  const key = first.startKeyFor('bust', 'b')
  assert.equal(first.startKeyFor('bust', 'b'), key, 'pressed again before an answer')
  assert.notEqual(first.startKeyFor('figure', 'f'), key, 'other choices, another key')
  const reloaded = await page()
  assert.equal(reloaded.startKeyFor('bust', 'b'), key, 'the same start after a reload')
  reloaded.startAnswered('bust', 'some other key')
  assert.equal(reloaded.startKeyFor('bust', 'b'), key, 'only its own answer lets the key go')
  reloaded.startAnswered('bust', key)
  const later = await page()
  assert.notEqual(later.startKeyFor('bust', 'b'), key, 'answered: the next press is a new start')
})

it('storage that refuses a write after an earlier one is not read back stale', async () => {
  const keys = await page()
  const first = keys.startKeyFor('bust', 'b')
  refusing = true
  keys.startKeyFor('figure', 'f')
  keys.startAnswered('bust', first)
  assert.notEqual(keys.startKeyFor('bust', 'b'), first, 'answered in memory: the stored copy is not used')
})

it('a stored value of another shape is read as no pending starts', async () => {
  for (const raw of ['null', '[]', '"text"', '{not json', JSON.stringify({ bust: { key: 7 }, other: null })]) {
    store.set('myriad-turn-keyforms-starts', raw)
    const keys = await page()
    assert.match(keys.startKeyFor('bust', 'b'), /^rig-/, raw)
  }
})

it('a job picked up lets go of the pending starts of its portrait only', async () => {
  const keys = await page()
  const bust = keys.startKeyFor('bust-turn', keys.startSubject('/m.png'))
  const figure = keys.startKeyFor('figure-turn', keys.startSubject('/m.png', 'w-1'))
  keys.startsPickedUp(keys.startSubject('/m.png'))
  assert.notEqual(keys.startKeyFor('bust-turn', keys.startSubject('/m.png')), bust)
  assert.equal(keys.startKeyFor('figure-turn', keys.startSubject('/m.png', 'w-1')), figure)
})
