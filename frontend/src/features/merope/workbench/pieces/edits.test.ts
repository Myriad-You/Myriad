import type { Playback, Step } from './edits.ts'
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { armLayers, draftFrom, isBaseOf, motionFor, named, pieceRows, previewFrom, recordFrom, rowOfLayer, sameDraft, stiffer, withChange } from './edits.ts'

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

test('a draft is one whole record: places, then what is off, then colours, then what fit nothing', () => {
  const rows = pieceRows(split)
  let draft = draftFrom(undefined, rows, [])
  draft = withChange(draft, 'earwear:birdcage@l', { removed: true })
  draft = withChange(draft, 'topwear:bow', { recolor: { hue: 120, saturation: 0, lightness: -10 }, order: { above: 'front-hair' } })
  draft = withChange(draft, 'topwear:bow', { ...draft.changes['topwear:bow'], motion: null })
  draft = { ...draft, unmatched: [{ op: 'remove', target: 'headwear:gone' }] }
  const record = recordFrom(draft, rows, 'portrait')
  assert.deepEqual(record, {
    recordVersion: 1,
    basis: { sourceMasterAssetId: 'portrait' },
    steps: [
      { op: 'order', target: 'topwear:bow', above: 'front-hair' },
      { op: 'motion', target: 'topwear:bow', motion: null },
      { op: 'remove', target: 'earwear:birdcage@l' },
      { op: 'recolor', target: 'topwear:bow', hue: 120, saturation: 0, lightness: -10 },
      { op: 'remove', target: 'headwear:gone' },
    ],
  })

  // Read back, as the package stores it (keys sorted), it is the same draft and the same record.
  const stored = JSON.parse(JSON.stringify(record, (_, value) => value && typeof value === 'object' && !Array.isArray(value)
    ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)))
    : value))
  const { boneless, ...bow } = draft.changes['topwear:bow']
  assert.equal(boneless, true, 'made still here')
  assert.deepEqual(draftFrom(stored, rows, []), { ...draft, changes: { ...draft.changes, 'topwear:bow': bow } })
  assert.ok(sameDraft(draftFrom(stored, rows, []), draft, rows))
  assert.ok(!sameDraft(draftFrom(undefined, rows, []), draft, rows))
})

test('a change undone leaves nothing behind; a colour of no shift is no step', () => {
  const rows = pieceRows(coarse)
  let draft = withChange(draftFrom(undefined, rows, []), 'neckwear', { recolor: { hue: 0, saturation: 0, lightness: 0 } })
  assert.deepEqual(draft.changes, {})
  draft = withChange(draft, 'neckwear', { removed: true })
  draft = withChange(draft, 'neckwear', { removed: false })
  assert.deepEqual(recordFrom(draft, rows, 'p').steps, [])
})

test('a tint made in the desktop studio is kept when anything else changes, and drawn', () => {
  const rows = pieceRows(split)
  const tint = { color: '#e6a0b4', strength: 70 }
  const stored = {
    recordVersion: 1 as const,
    basis: { sourceMasterAssetId: 'p' },
    steps: [
      { op: 'recolor' as const, target: 'topwear:bow', hue: 0, saturation: 0, lightness: 0, tint },
      { op: 'recolor' as const, target: 'topwear:cardigan', hue: 5, saturation: 0, lightness: 0, tint: { ...tint, strength: 0 } },
    ],
  }
  let draft = draftFrom(stored, rows, [])
  const bow = draft.changes['topwear:bow']
  draft = withChange(draft, 'topwear:bow', { ...bow, recolor: { ...bow.recolor!, lightness: 20 } })
  draft = withChange(draft, 'earwear:birdcage@l', { removed: true })
  assert.deepEqual(recordFrom(draft, rows, 'p').steps, [
    { op: 'remove', target: 'earwear:birdcage@l' },
    { op: 'recolor', target: 'topwear:cardigan', hue: 5, saturation: 0, lightness: 0 },
    { op: 'recolor', target: 'topwear:bow', hue: 0, saturation: 0, lightness: 20, tint },
  ])
  assert.deepEqual(previewFrom(draftFrom(stored, rows, []), rows, null).recolor.find(entry => entry.layers.includes('topwear:bow'))?.tint, tint)
  // The tint alone is a change: it stays a step.
  assert.deepEqual(recordFrom(draftFrom(stored, rows, []), rows, 'p').steps.at(-1), stored.steps[0])
})

test('names given and layers drawn over in the desktop studio are kept, a layer drawn over before its colour', () => {
  const rows = pieceRows(split)
  const redraw = (target: string, of: string) => ({ op: 'replace' as const, target, of: of.repeat(64), image: 'f'.repeat(64) })
  const stored = { recordVersion: 1 as const, basis: { sourceMasterAssetId: 'p' }, steps: [
    { op: 'rename' as const, target: 'topwear:cardigan', label: '米色开衫' },
    { op: 'remove' as const, target: 'topwear:bow' },
    redraw('topwear:cardigan', '1'),
    redraw('topwear:cardigan.lining', '2'),
  ] }
  const draft = draftFrom(stored, rows, [])
  assert.deepEqual(draft.unmatched, [])
  assert.deepEqual(recordFrom(draft, rows, 'p'), stored, 'saved again as loaded')
  assert.deepEqual(named(rows, draft.changes).map(row => row.label), ['米色开衫', '领结', '鸟笼耳饰'])

  // A colour given here goes after the picture it colours, and taking it back leaves the rest.
  const change = draft.changes['topwear:cardigan']
  const recoloured = withChange(draft, 'topwear:cardigan', { ...change, recolor: { hue: 10, saturation: 0, lightness: 0 } })
  assert.deepEqual(recordFrom(recoloured, rows, 'p').steps, [...stored.steps, { op: 'recolor', target: 'topwear:cardigan', hue: 10, saturation: 0, lightness: 0 }])
  assert.ok(sameDraft(withChange(recoloured, 'topwear:cardigan', { ...change, recolor: undefined }), draft, rows))

  // Either is a change on its own: a colour given and taken back leaves it.
  for (const step of [stored.steps[0], stored.steps[2]]) {
    const only = draftFrom({ ...stored, steps: [step] }, rows, [])
    const back = withChange(only, 'topwear:cardigan', { ...only.changes['topwear:cardigan'], recolor: undefined })
    assert.deepEqual(recordFrom(back, rows, 'p').steps, [step])
  }

  // A layer or piece this figure has not is kept as it was, and said to name nothing here.
  const gone = [redraw('topwear:gone', '3'), { op: 'rename' as const, target: 'topwear:gone', label: 'x' }]
  assert.deepEqual(draftFrom({ ...stored, steps: gone }, rows, []).unmatched, gone)
})

test('the preview hides what is off, shifts what is recoloured and marks the chosen piece', () => {
  const rows = pieceRows(split)
  let draft = withChange(draftFrom(undefined, rows, []), 'topwear:cardigan', { recolor: { hue: 30, saturation: 10, lightness: 0 } })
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
  const draft = draftFrom(stored, rows, [])
  assert.deepEqual(draft.changes['topwear:bow'], { motion: sway })
  assert.deepEqual(draft.unmatched, [])
  assert.deepEqual(recordFrom(draft, rows, 'p'), stored)
  const gone = { op: 'motion' as const, target: 'headwear:gone', motion: null }
  assert.deepEqual(draftFrom({ ...stored, steps: [gone] }, rows, []).unmatched, [gone])
})

test('picking a motion keeps the part\'s own anchor and bone; a new one hangs from the top middle', () => {
  const rows = pieceRows({
    version: 7,
    layers: [
      { name: 'recovered-earwear', role: 'earwear', x: 100, y: 200, w: 40, h: 80 },
      { name: 'neckwear', role: 'neckwear', x: 10, y: 20, w: 30, h: 10 },
      { name: 'footwear-l', role: 'footwear', side: 'L', x: 40, y: 800, w: 30, h: 40 },
    ],
    partProfile: { parts: [
      { layer: 'recovered-earwear', motion: 'other' as never },
      { layer: 'recovered-earwear', motion: 'dangle', anchor: [120, 205], bone: 'head', material: 'metal', stiffness: 0.7, weight: 0.6 },
    ] },
  })
  const [ear, neck, shoe] = rows
  assert.equal(ear.motion?.motion, 'dangle')
  assert.deepEqual(motionFor(ear, 'dangle'), ear.motion, 'the same kind keeps its springs')
  assert.deepEqual(motionFor(ear, 'flutter'), { motion: 'flutter', anchor: [120, 205], bone: 'head', material: 'metal', stiffness: 0.2, weight: 0.25 })
  assert.deepEqual(motionFor(neck, 'sway'), { motion: 'sway', anchor: [25, 20], bone: 'chest', material: 'cloth', stiffness: 0.5, weight: 0.5 })
  assert.equal(motionFor(shoe, 'sway').bone, 'footL')
  assert.equal(stiffer(motionFor(neck, 'sway'), 1).stiffness, 0.65)
  assert.equal(stiffer({ ...sway, stiffness: 0.1 }, -1).stiffness, 0)
})

test('a piece with parts on different bones marks mixedParts, and the studio\'s steps are kept where it puts them', () => {
  const rows = pieceRows({
    version: 9,
    layers: [
      { name: 'topwear:a', role: 'topwear', piece: 'topwear:a', x: 10, y: 20, w: 40, h: 40 },
      { name: 'topwear:a.b', role: 'topwear', piece: 'topwear:a', x: 30, y: 50, w: 20, h: 20 },
    ],
    partProfile: { parts: [
      { layer: 'topwear:a', motion: 'sway', anchor: [30, 20], bone: 'chest', material: 'cloth', stiffness: 0.5, weight: 0.5 },
      { layer: 'topwear:a.b', motion: 'sway', anchor: [40, 50], bone: 'upperArmL', material: 'cloth', stiffness: 0.5, weight: 0.5 },
    ] },
  })
  assert.equal(rows[0]?.mixedParts, true)
  assert.deepEqual(rows[0]?.hangsFrom, [30, 20])
  type Stored = NonNullable<Playback['editRecord']>['steps'][number]
  const assign = { op: 'assign', target: 'objects:brooch', label: 'brooch', from: 'topwear:a', mask: '0'.repeat(64), x: 0, y: 0 } as unknown as Stored
  const add = { op: 'add', target: 'headwear:star', label: 'star', image: '1'.repeat(64), x: 1, y: 2, mount: 'front-hair', above: 'topwear:a' } as unknown as Stored
  const joint = { op: 'joint', target: 'elbowL', x: 3, y: 4 } as unknown as Stored
  const removeA = { op: 'remove', target: 'topwear:a' } as Stored
  // As the studio saves them: pixels moved out of the top before it is taken off, a joint last.
  const stored = { recordVersion: 1, basis: { sourceMasterAssetId: 'p' }, steps: [add, assign, removeA, joint] }
  const draft = draftFrom(stored, rows, [])
  assert.deepEqual(draft.changes, { 'topwear:a': { removed: true } })
  assert.deepEqual(draft.unmatched, [])
  assert.deepEqual(recordFrom(draft, rows, 'p'), stored, 'saved again as loaded')
  // A change made here goes between them: what the studio added still comes first, the joint after.
  const recoloured = withChange(draft, 'topwear:a', { recolor: { hue: 10, saturation: 0, lightness: 0 } })
  assert.deepEqual(recordFrom(recoloured, rows, 'p').steps.map(step => step.op), ['add', 'assign', 'recolor', 'joint'])
  // As the studio reads them: a joint given twice once, at its last place; an addition placed
  // against no piece names nothing here.
  const unplaced = { op: 'add', target: 'headwear:bow', label: 'bow', image: '2'.repeat(64), x: 0, y: 0, mount: 'front-hair' } as unknown as Stored
  const moved = { ...joint, x: 5 } as Stored
  const twice = draftFrom({ ...stored, steps: [joint, unplaced, moved] }, rows, [])
  assert.deepEqual(twice.joints, [moved])
  assert.deepEqual(twice.unmatched, [unplaced])
})

test('pieces of one kind without labels are numbered', () => {
  const rows = pieceRows({ version: 9, layers: [
    { name: 'earwear:a', role: 'earwear', piece: 'earwear:a' },
    { name: 'earwear:b', role: 'earwear', piece: 'earwear:b' },
  ], pieces: { pieces: [{ id: 'earwear:a', kind: 'accessory' }, { id: 'earwear:b', kind: 'accessory' }] } })
  assert.deepEqual(rows.map(row => row.ordinal), [1, 2])
  // One given a name goes by it, with no number after it.
  assert.deepEqual(named(rows, { 'earwear:a': { name: '铃铛' } }).map(row => [row.label, row.ordinal]), [['铃铛', undefined], [undefined, 2]])
})

test('what the studio does to her arms is kept where it puts it: a sleeve marked before the colour it turns with', () => {
  const playback: Playback = { version: 9, layers: [
    { name: 'topwear:a', role: 'topwear', piece: 'topwear:a' },
    { name: 'headwear:c', role: 'headwear', piece: 'headwear:c' },
    { name: 'handwear-l', role: 'handwear', side: 'L' },
    { name: 'arm-variant-wave-left', role: 'arm-variant', side: 'L' },
    { name: 'arm-variant-hand-wave-left', role: 'arm-variant-hand', side: 'L' },
  ] }
  const rows = pieceRows(playback)
  const arms = armLayers(playback)
  assert.deepEqual(arms, ['handwear-l', 'arm-variant-wave-left', 'arm-variant-hand-wave-left'])
  assert.deepEqual(rows.map(row => row.target), ['topwear:a', 'headwear:c'], 'no arm is a row')
  const redraw = (target: string) => ({ op: 'replace' as const, target, of: '1'.repeat(64), image: '2'.repeat(64) })
  const region = (target: string, layer: string) => ({ op: 'region' as const, target, layer, mask: '3'.repeat(64), x: 1, y: 2 })
  const hold = (side: string, up: number, target = 'wave') => ({ op: 'hold' as const, target, side, out: 0.1, up })
  const colour = { op: 'recolor' as const, target: 'topwear:a', hue: 10, saturation: 0, lightness: 0 }
  const stored = { recordVersion: 1 as const, basis: { sourceMasterAssetId: 'p' }, steps: [
    { op: 'remove' as const, target: 'headwear:c' },
    redraw('topwear:a'),
    redraw('arm-variant-wave-left'),
    region('topwear:a', 'handwear-l'),
    region('topwear:a', 'arm-variant-wave-left'),
    colour,
    { op: 'joint' as const, target: 'elbowL', x: 3, y: 4 },
    hold('L', 0.2),
    hold('R', 0),
  ] }
  const draft = draftFrom(stored, rows, arms)
  assert.deepEqual(draft.unmatched, [])
  assert.deepEqual(recordFrom(draft, rows, 'p'), stored, 'saved again as loaded')

  // Another colour given here still comes after the sleeves; the colour taken back leaves them marked.
  const change = draft.changes['topwear:a']
  const other = withChange(draft, 'topwear:a', { ...change, recolor: { hue: 90, saturation: 0, lightness: 0 } })
  assert.deepEqual(recordFrom(other, rows, 'p').steps, stored.steps.map(step => (step === colour ? { ...colour, hue: 90 } : step)))
  const plain = withChange(draft, 'topwear:a', { ...change, recolor: undefined })
  assert.deepEqual(recordFrom(plain, rows, 'p').steps, stored.steps.filter(step => step !== colour))

  // The garment taken off has no sleeve marked, or its arm would be cut; put back, it has.
  const off = withChange(draft, 'topwear:a', { ...change, removed: true })
  assert.deepEqual(recordFrom(off, rows, 'p').steps.map(step => step.op), ['remove', 'remove', 'replace', 'joint', 'hold', 'hold'])
  assert.deepEqual(recordFrom(withChange(off, 'topwear:a', change), rows, 'p'), stored)

  // A hand held twice is held once, at its last place, and an arm drawn over twice is drawn once; what names no arm or garment here is said so.
  const gone = [region('topwear:gone', 'handwear-l'), region('topwear:a', 'handwear-r'), redraw('handwear-r')]
  const twice = draftFrom({ ...stored, steps: [hold('L', 0.2), hold('R', 0), hold('L', 0, 'chin'), hold('L', 0.1), redraw('handwear-l'), { ...redraw('handwear-l'), image: '4'.repeat(64) }, ...gone] }, rows, arms)
  assert.deepEqual(twice.holds, [hold('L', 0.1), hold('R', 0), hold('L', 0, 'chin')])
  assert.deepEqual(twice.arms, [{ ...redraw('handwear-l'), image: '4'.repeat(64) }])
  assert.deepEqual(twice.unmatched, gone)
})

test('how things move, as the studio sets it, is kept and names nothing missing; what is off or still has no chains', () => {
  const rows = pieceRows(split)
  const chain = (target: string, chains: unknown) => ({ op: 'chain' as const, target, chains })
  const stored = { recordVersion: 1 as const, basis: { sourceMasterAssetId: 'p' }, steps: [
    { op: 'recolor' as const, target: 'topwear:bow', hue: 10, saturation: 0, lightness: 0 },
    { op: 'hold' as const, target: 'wave', side: 'L', out: 0.1, up: 0.2 },
    chain('topwear:cardigan.lining', null),
    chain('topwear:bow', [[[154, 100], [154, 120]]]),
    { op: 'strands' as const, target: 'front-hair', strands: [{ x: 104, rootY: 100.5, tipY: 118 }] },
    { op: 'arm' as const, target: 'chest', side: 'R', pose: 'raised', joint: 'elbow', x: 113.5, y: 276 },
    { op: 'anchor' as const, target: 'neckPivot', x: 204.5, y: 262 },
    { op: 'turn' as const, target: 'face', way: 'plus', x: 6.5, y: -4, wide: 0.93, high: 1.07 },
    { op: 'remove' as const, target: 'headwear:gone' },
  ] }
  const draft = draftFrom(stored, rows, [], ['front-hair'])
  assert.deepEqual(draft.unmatched, [stored.steps.at(-1)], 'only what is gone may be cleared')
  assert.deepEqual(recordFrom(draft, rows, 'p'), stored, 'saved again as loaded')

  const bow = draft.changes['topwear:bow']
  const chained = (change: Parameters<typeof withChange>[2]) => recordFrom(withChange(draft, 'topwear:bow', change), rows, 'p').steps
    .filter(step => step.op === 'chain').map(step => step.target)
  assert.deepEqual(chained({ removed: true }), ['topwear:cardigan.lining'])
  assert.deepEqual(chained({ ...bow, motion: null }), ['topwear:cardigan.lining'])
  assert.deepEqual(chained({ ...bow, motion: { ...sway, motion: 'rigid' } }), ['topwear:cardigan.lining'])
  assert.deepEqual(chained({ ...bow, motion: sway }), ['topwear:cardigan.lining', 'topwear:bow'])
  // Read as still and swinging by its chains, it stays so, whatever else changes.
  const swung = { ...stored, steps: [{ op: 'motion' as const, target: 'topwear:bow', motion: null }, chain('topwear:bow', [[[154, 100], [154, 120]]])] }
  const other = withChange(draftFrom(swung, rows, []), 'topwear:cardigan', { recolor: { hue: 5, saturation: 0, lightness: 0 } })
  assert.deepEqual(recordFrom(other, rows, 'p').steps.map(step => step.op), ['motion', 'recolor', 'chain'])
  // Of a layer no longer here, it can be cleared; of a piece the studio added, it is not gone.
  const lost = [chain('topwear:gone', null), { op: 'strands' as const, target: 'front-hair-9', strands: [] }]
  assert.deepEqual(draftFrom({ ...stored, steps: lost }, rows, [], ['front-hair']).unmatched, lost)
  const star = { op: 'add' as const, target: 'headwear:star', above: 'topwear:bow' }
  assert.deepEqual(draftFrom({ ...stored, steps: [star, chain('headwear:star', [])] }, rows, []).unmatched, [])
  // Nor is there anything to take the chains of what is off away from.
  assert.ok(!recordFrom(withChange(draft, 'topwear:cardigan', { removed: true }), rows, 'p').steps.some(step => step.target === 'topwear:cardigan.lining'))
})

test('a piece drawn only inside another is taken off before it', () => {
  const playback: Playback = {
    version: 10,
    layers: ['topwear:coat', 'topwear:shirt', 'topwear:pin'].map(name => ({ name, role: 'topwear', piece: name })),
    drawing: { clips: [{ layers: ['topwear:shirt'], inside: ['topwear:coat'] }, { layers: ['topwear:pin'], inside: ['topwear:shirt'] }] },
  }
  const off = (of: Playback) => {
    const rows = pieceRows(of)
    const draft = rows.reduce((all, row) => withChange(all, row.target, { removed: true }), draftFrom(undefined, rows, []))
    return recordFrom(draft, rows, 'p').steps.map(step => step.target)
  }
  assert.deepEqual(off(playback), ['topwear:pin', 'topwear:shirt', 'topwear:coat'])
  assert.deepEqual(off({ ...playback, version: 9 }), ['topwear:coat', 'topwear:shirt', 'topwear:pin'], 'an older package has no such field')
})

test('the step that takes the chains away from a piece made still goes when it is as it was again', () => {
  const rows = pieceRows(split)
  const rigid = { ...sway, motion: 'rigid' as const }
  const none = { op: 'chain' as const, target: 'topwear:cardigan.lining', chains: null }
  const still = { op: 'motion' as const, target: 'topwear:cardigan', motion: rigid }
  const recorded = (steps: Step[]) => draftFrom({ recordVersion: 1, basis: { sourceMasterAssetId: 'p' }, steps }, rows, [])
  const draft = recorded([still, none])
  const saved = (change: Parameters<typeof withChange>[2], of = draft) => recordFrom(withChange(of, 'topwear:cardigan', change), rows, 'p').steps
  const cardigan = draft.changes['topwear:cardigan']
  assert.deepEqual(recordFrom(draft, rows, 'p').steps, [still, none], 'saved again as loaded')
  assert.deepEqual(saved({ ...cardigan, recolor: { hue: 5, saturation: 0, lightness: 0 } }).map(step => step.op), ['motion', 'recolor', 'chain'])
  assert.deepEqual(saved({ ...cardigan, motion: undefined }), [])
  assert.deepEqual(saved({ ...cardigan, motion: sway }).map(step => step.op), ['motion'])
  assert.deepEqual(saved({ ...cardigan, removed: true }).map(step => step.op), ['remove'])
  // Given chains besides, or not made still, it keeps what the record says.
  const given = { ...none, chains: [[[1, 2], [3, 4]]] }
  for (const steps of [[none], [{ ...still, motion: sway }, none], [still, none, given]]) {
    const other = recorded(steps)
    assert.deepEqual(recordFrom(other, rows, 'p').steps, steps)
    assert.deepEqual(saved({ ...other.changes['topwear:cardigan'], motion: undefined }, other), steps.filter(step => step.op === 'chain'))
  }
})

test('a figure brought in is not edited on a package of another set', () => {
  assert.equal(isBaseOf({ sourceMasterAssetId: '/a' }, { sourceMasterAssetId: '/a' }), true)
  assert.equal(isBaseOf({ sourceMasterAssetId: '/a' }, { sourceMasterAssetId: '/b' }), false)
})
