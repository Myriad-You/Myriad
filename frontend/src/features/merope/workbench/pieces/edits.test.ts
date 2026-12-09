import type { Playback } from './edits.ts'
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { draftFrom, motionFor, pieceRows, previewFrom, recordFrom, rowOfLayer, sameDraft, stiffer, withChange } from './edits.ts'

/** A package split the old way, as the site's figures are today. */
const coarse: Playback = {
  version: 7,
  layers: [
    { name: 'back-hair', role: 'back-hair' },
    { name: 'handwear-L', role: 'handwear' },
    { name: 'topwear', role: 'topwear' },
    { name: 'neckwear', role: 'neckwear' },
    { name: 'face', role: 'face' },
    { name: 'recovered-earwear', role: 'earwear' },
    { name: 'recovered-earwear-2', role: 'earwear' },
    { name: 'headwear', role: 'headwear' },
    { name: 'headwear.clip', role: 'headwear' },
  ],
}

/** A package split piece by piece (version 9). */
const split: Playback = {
  version: 9,
  layers: [
    { name: 'skin', role: 'topwear', piece: 'skin' },
    { name: 'topwear:cardigan', role: 'topwear', piece: 'topwear:cardigan' },
    { name: 'topwear:cardigan.lining', role: 'topwear', piece: 'topwear:cardigan' },
    { name: 'topwear:bow', role: 'topwear', piece: 'topwear:bow' },
    { name: 'earwear:birdcage@l', role: 'earwear', piece: 'earwear:birdcage@l' },
  ],
  pieces: { pieces: [
    { id: 'skin', kind: 'body' },
    { id: 'topwear:cardigan', label: '开衫', kind: 'garment' },
    { id: 'topwear:bow', label: '领结', kind: 'accessory' },
    { id: 'earwear:birdcage@l', label: '鸟笼耳饰', kind: 'accessory' },
  ] },
}

test('an old split gives a row per worn layer; a garment holding skin is shown, not changed', () => {
  const rows = pieceRows(coarse)
  assert.deepEqual(rows.map(row => [row.target, row.ordinal, row.holdsSkin]), [
    ['topwear', undefined, true],
    ['neckwear', undefined, false],
    ['recovered-earwear', 1, false],
    ['recovered-earwear-2', 2, false],
    ['headwear', undefined, false],
  ])
  assert.deepEqual(rows.find(row => row.target === 'headwear')?.layers, ['headwear', 'headwear.clip'])
})

test('a piece split gives a row per piece, with its label; the body is not one', () => {
  const rows = pieceRows(split)
  assert.deepEqual(rows.map(row => [row.target, row.label, row.layers.length, row.holdsSkin]), [
    ['topwear:cardigan', '开衫', 2, false],
    ['topwear:bow', '领结', 1, false],
    ['earwear:birdcage@l', '鸟笼耳饰', 1, false],
  ])
  assert.equal(rowOfLayer(rows, 'topwear:cardigan.lining')?.target, 'topwear:cardigan')
})

test('a draft is one whole record: colours, then places, then what is off, then what fit nothing', () => {
  const rows = pieceRows(split)
  let draft = draftFrom(undefined, rows)
  draft = withChange(draft, 'earwear:birdcage@l', { removed: true })
  draft = withChange(draft, 'topwear:bow', { recolor: { hue: 120, saturation: 0, lightness: -10 }, order: { above: 'front-hair' } })
  draft = withChange(draft, 'topwear:bow', { ...draft.changes['topwear:bow'], motion: null })
  draft = { ...draft, unmatched: [{ op: 'remove', target: 'headwear:gone' }] }
  const record = recordFrom(draft, rows, 'portrait')
  assert.deepEqual(record, {
    recordVersion: 1,
    basis: { sourceMasterAssetId: 'portrait' },
    steps: [
      { op: 'recolor', target: 'topwear:bow', hue: 120, saturation: 0, lightness: -10 },
      { op: 'order', target: 'topwear:bow', above: 'front-hair' },
      { op: 'motion', target: 'topwear:bow', motion: null },
      { op: 'remove', target: 'earwear:birdcage@l' },
      { op: 'remove', target: 'headwear:gone' },
    ],
  })

  // Read back, as the package stores it (keys sorted), it is the same draft and the same record.
  const stored = JSON.parse(JSON.stringify(record, (_, value) => value && typeof value === 'object' && !Array.isArray(value)
    ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)))
    : value))
  assert.deepEqual(draftFrom(stored, rows), draft)
  assert.ok(sameDraft(draftFrom(stored, rows), draft, rows))
  assert.ok(!sameDraft(draftFrom(undefined, rows), draft, rows))
})

test('a change undone leaves nothing behind; a colour of no shift is no step', () => {
  const rows = pieceRows(coarse)
  let draft = withChange(draftFrom(undefined, rows), 'neckwear', { recolor: { hue: 0, saturation: 0, lightness: 0 } })
  assert.deepEqual(draft.changes, {})
  draft = withChange(draft, 'neckwear', { removed: true })
  draft = withChange(draft, 'neckwear', { removed: false })
  assert.deepEqual(recordFrom(draft, rows, 'p').steps, [])
})

test('the preview hides what is off, shifts what is recoloured and marks the chosen piece', () => {
  const rows = pieceRows(split)
  let draft = withChange(draftFrom(undefined, rows), 'topwear:cardigan', { recolor: { hue: 30, saturation: 10, lightness: 0 } })
  draft = withChange(draft, 'earwear:birdcage@l', { removed: true, recolor: { hue: 90, saturation: 0, lightness: 0 } })
  assert.deepEqual(previewFrom(draft, rows, 'topwear:bow'), {
    hidden: ['earwear:birdcage@l'],
    recolor: [{ layers: ['topwear:cardigan', 'topwear:cardigan.lining'], hue: 30, saturation: 10, lightness: 0 }],
    selected: ['topwear:bow'],
  })
})

test('on an old split, a layer named for its role is the whole class, as the edit program reads it', () => {
  const rows = pieceRows({ version: 7, layers: [
    { name: 'earwear', role: 'earwear' },
    { name: 'recovered-earwear', role: 'earwear' },
    { name: 'neckwear', role: 'neckwear' },
  ] })
  assert.deepEqual(rows.map(row => [row.target, row.layers, row.ordinal]), [
    ['earwear', ['earwear', 'recovered-earwear'], undefined],
    ['neckwear', ['neckwear'], undefined],
  ])
})

const sway = { motion: 'sway' as const, anchor: [1, 2] as [number, number], bone: 'head', material: 'cloth', stiffness: 0.5, weight: 0.5 }

test('how a piece moves reads back as the change it was; one that names nothing here can be cleared', () => {
  const rows = pieceRows(split)
  const stored = { recordVersion: 1 as const, basis: { sourceMasterAssetId: 'p' }, steps: [
    { op: 'motion' as const, target: 'topwear:bow', motion: sway },
    { op: 'remove' as const, target: 'earwear:birdcage@l' },
  ] }
  const draft = draftFrom(stored, rows)
  assert.deepEqual(draft.changes['topwear:bow'], { motion: sway })
  assert.deepEqual(draft.unmatched, [])
  assert.deepEqual(recordFrom(draft, rows, 'p'), stored)
  const gone = { op: 'motion' as const, target: 'headwear:gone', motion: null }
  assert.deepEqual(draftFrom({ ...stored, steps: [gone] }, rows).unmatched, [gone])
})

test('picking a motion keeps the part\'s own anchor and bone; a new one hangs from the top middle', () => {
  const rows = pieceRows({
    version: 7,
    layers: [
      { name: 'recovered-earwear', role: 'earwear', x: 100, y: 200, w: 40, h: 80 },
      { name: 'neckwear', role: 'neckwear', x: 10, y: 20, w: 30, h: 10 },
    ],
    partProfile: { parts: [{ layer: 'recovered-earwear', motion: 'dangle', anchor: [120, 205], bone: 'head', material: 'metal', stiffness: 0.7, weight: 0.6 }] },
  })
  const [ear, neck] = rows
  assert.equal(ear.motion?.motion, 'dangle')
  assert.deepEqual(motionFor(ear, 'dangle'), ear.motion, 'the same kind keeps its springs')
  assert.deepEqual(motionFor(ear, 'flutter'), { motion: 'flutter', anchor: [120, 205], bone: 'head', material: 'metal', stiffness: 0.2, weight: 0.25 })
  assert.deepEqual(motionFor(neck, 'sway'), { motion: 'sway', anchor: [25, 20], bone: 'neck', material: 'cloth', stiffness: 0.5, weight: 0.5 })
  assert.equal(stiffer(motionFor(neck, 'sway'), 1).stiffness, 0.65)
  assert.equal(stiffer({ ...sway, stiffness: 0.1 }, -1).stiffness, 0)
})

test('pieces of one kind without labels are numbered', () => {
  const rows = pieceRows({ version: 9, layers: [
    { name: 'earwear:a', role: 'earwear', piece: 'earwear:a' },
    { name: 'earwear:b', role: 'earwear', piece: 'earwear:b' },
  ], pieces: { pieces: [{ id: 'earwear:a', kind: 'accessory' }, { id: 'earwear:b', kind: 'accessory' }] } })
  assert.deepEqual(rows.map(row => row.ordinal), [1, 2])
})
