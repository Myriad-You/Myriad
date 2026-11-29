import type { TurnKeyformsAsked } from '../turnKeyformsApi'
import assert from 'node:assert/strict'
import test from 'node:test'
import merope from '../../../i18n/merope.en-US.json'
import { followedImportWords } from './rigImportCopy'

const labels = merope as Parameters<typeof followedImportWords>[0]

function asked(patch: Partial<TurnKeyformsAsked>): TurnKeyformsAsked {
  return { head: false, body: false, plain: false, fromArchive: null, expressions: null, arms: null, ...patch }
}

test('a followed result is told by how it was made and what the preflight takes, in one sentence', () => {
  const words = (made: Parameters<typeof followedImportWords>[1]) => followedImportWords(labels, made)
  assert.equal(
    words({ asked: asked({ fromArchive: { id: 'a', refit: true } }), expressions: false, arms: false }),
    'This result was made elsewhere: a kept job, refitted to this portrait. The boxes show what Start makes next.',
  )
  assert.equal(
    words({ asked: asked({ fromArchive: { id: 'a', refit: false }, expressions: true, arms: true }), expressions: true, arms: true }),
    'This result was made elsewhere: a kept job, loaded as it was. It is imported with the redrawn expressions and the gesture arms. The boxes show what Start makes next.',
  )
  // Asked for expressions, but the preflight takes none: they are not said.
  assert.equal(
    words({ asked: asked({ head: true, body: true, expressions: true }), expressions: false, arms: false }),
    'This result was made elsewhere: a split with the head\'s turn and the body keyed. The boxes show what Start makes next.',
  )
  assert.equal(
    words({ asked: asked({ head: true }), expressions: true, arms: false }),
    'This result was made elsewhere: a split with the head\'s turn keyed. It is imported with the redrawn expressions. The boxes show what Start makes next.',
  )
  assert.equal(
    words({ asked: undefined, expressions: false, arms: true }),
    'This result was made elsewhere: a split that did not report its choices. It is imported with the gesture arms. The boxes show what Start makes next.',
  )
  assert.ok(words({ asked: asked({ plain: true }), expressions: false, arms: false }).includes(merope.rigJobMadePlain))
})
