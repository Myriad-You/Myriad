import assert from 'node:assert/strict'
import test from 'node:test'
import { hasRigFor } from './rigReady'

test('a portrait has a rig when a playable one was made for it, and no other', () => {
  const rig = { sourceMasterAssetId: '/a.png', anime25dPlayback: { layers: [] } } as never
  assert.equal(hasRigFor(rig, '/a.png'), true)
  assert.equal(hasRigFor(rig, '/b.png'), false, 'a rig of another portrait')
  assert.equal(hasRigFor(rig, null), false)
  assert.equal(hasRigFor(null, '/a.png'), false)
  assert.equal(hasRigFor({ sourceMasterAssetId: '/a.png' } as never, '/a.png'), false, 'no playback')
})
