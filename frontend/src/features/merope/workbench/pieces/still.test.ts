import type { StillLayer } from './still.ts'
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { atlasPointOf, cutOf, pickAt, restLayers, shiftPixel, stillOf, tintFactors } from './still.ts'

function layer(name: string, extra: Partial<StillLayer> = {}): StillLayer {
  return { name, x: 10, y: 20, w: 40, h: 80, atlas: { x: 0.25, y: 0.5, w: 0.1, h: 0.2 }, ...extra }
}

test('the still is the figure at rest: open eyes and a closed mouth, no raised arm, by z', () => {
  const still = stillOf({ pixelCanvas: { width: 100, height: 200 }, layers: [
    layer('face', { z: 2 }),
    layer('hair', { z: 9 }),
    layer('eyes', { z: 5, fade: 'eyeOpen' }),
    layer('eyes-closed', { z: 6, fade: 'eyeClose' }),
    layer('mouth', { z: 4, fade: 'mouthClose' }),
    layer('arm-wave', { z: 7, armVariant: {} }),
    layer('back', { z: 0, fade: null }),
    { name: 'broken' },
  ] })
  assert.ok(still)
  assert.deepEqual(restLayers(still).map(l => l.name), ['back', 'face', 'mouth', 'eyes', 'hair'])
  assert.equal(stillOf({ layers: [] }), null)
})

test('a layer\'s cut is cropped as the player crops it, and a point maps into it', () => {
  assert.deepEqual(cutOf(layer('a'), 1000, 500), { x: 250, y: 250, w: 100, h: 100 })
  assert.deepEqual(cutOf(layer('a', { atlas: { x: 0, y: 0, w: 0.0001, h: 0.0001 } }), 1000, 500), { x: 0, y: 0, w: 1, h: 1 })
  assert.deepEqual(atlasPointOf(layer('a'), 10, 20, 1000, 500), { x: 250, y: 250 })
  assert.deepEqual(atlasPointOf(layer('a'), 49.99, 99.99, 1000, 500), { x: 349, y: 349 })
  assert.equal(atlasPointOf(layer('a'), 50, 20, 1000, 500), null)
})

test('a pick finds the front-most piece drawn there, through what is not a piece and past what is hidden', () => {
  const layers = [layer('earring'), layer('hair'), layer('bow')]
  const solid = { width: 1000, height: 500, alphaAt: () => 255 }
  const pieces = (name: string) => name !== 'hair'
  assert.equal(pickAt(layers, 20, 30, solid, pieces, []), 'bow')
  assert.equal(pickAt(layers, 20, 30, solid, pieces, ['bow']), 'earring')
  assert.equal(pickAt(layers, 20, 30, { ...solid, alphaAt: () => 0 }, pieces, []), null)
  assert.equal(pickAt(layers, 0, 0, solid, pieces, []), null)
  assert.equal(pickAt(layers, Number.NaN, Number.NaN, solid, pieces, []), null)
  assert.equal(atlasPointOf(layer('a'), Number.NaN, 20, 1000, 500), null)
})

test('a colour turns as the edit program turns it; a grey only gets lighter or darker', () => {
  assert.deepEqual(shiftPixel(255, 0, 0, 120, 0, 0), [0, 255, 0])
  assert.deepEqual(shiftPixel(255, 0, 0, -120, 0, 0), [0, 0, 255])
  assert.deepEqual(shiftPixel(128, 128, 128, 90, 50, 0), [128, 128, 128])
  assert.deepEqual(shiftPixel(128, 128, 128, 0, 0, 100), [255, 255, 255])
  assert.deepEqual(shiftPixel(200, 100, 50, 0, -100, 0), [125, 125, 125])
  assert.deepEqual(shiftPixel(200, 100, 50, 0, 0, -100), [0, 0, 0])
  assert.deepEqual(shiftPixel(200, 100, 50, 0, 0, 0), [200, 100, 50])
})

test('a tint multiplies what the shift made, as the edit program does', () => {
  const rose = (strength: number) => tintFactors({ color: '#e67896', strength })
  assert.deepEqual(shiftPixel(255, 255, 255, 0, 0, 0, rose(100)), [230, 120, 150])
  assert.deepEqual(shiftPixel(128, 128, 128, 0, 0, 0, rose(100)), [115, 60, 75])
  assert.deepEqual(shiftPixel(0, 0, 0, 0, 0, 0, rose(100)), [0, 0, 0])
  assert.deepEqual(shiftPixel(0, 0, 0, 0, 0, 50, rose(100)), [115, 60, 75])
  assert.deepEqual(shiftPixel(255, 255, 255, 0, 0, 0, rose(50)), [243, 188, 203])
  // Rounded once: rounded before the tint too, its green is 43.
  assert.deepEqual(shiftPixel(2, 2, 2, 0, -100, 30, tintFactors({ color: '#3a6ea5', strength: 80 })), [30, 42, 56])
})
