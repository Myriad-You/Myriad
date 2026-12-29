// What the accessories panel edits, as data: the pieces of a package one may change, the draft of
// changes made to them, and the edit record and player preview that draft is (docs/edit-record.md
// in the player). No drawing and no I/O here. The desktop studio has the same module
// (myriad-figure-studio src/edits.ts): the two behave the same, and a change goes into both.

import type { Tint } from './still'

export const EDITABLE_ROLES = ['headwear', 'earwear', 'neckwear', 'topwear', 'bottomwear', 'legwear', 'footwear', 'objects'] as const
export type EditableRole = (typeof EDITABLE_ROLES)[number]

/** The first playback version whose layers name pieces (`piece`) and that has a piece table. */
const PIECES_VERSION = 9

/** The first that says which layers are drawn only inside others (`drawing`). */
const DRAWING_VERSION = 10

/** Coarse body garments that, split the old way, hold skin too: not changed as a whole. */
const HOLDS_SKIN: readonly string[] = ['topwear', 'bottomwear']

interface PlaybackLayer {
  name: string
  role?: string
  piece?: string
  side?: string | null
  x?: number
  y?: number
  w?: number
  h?: number
}

/** How a moving part moves (docs/format.md §5.10, the fields a `motion` step sets). */
export const MOTION_KINDS = ['rigid', 'sway', 'dangle', 'flutter'] as const
export type MotionKind = (typeof MOTION_KINDS)[number]

export interface Motion {
  motion: MotionKind
  anchor: [number, number]
  bone: string
  material: string
  stiffness: number
  weight: number
}

interface Part extends Partial<Motion> {
  layer?: string | null
}

export interface Playback {
  version?: number
  layers: PlaybackLayer[]
  pieces?: { pieces?: { id: string, label?: string, kind?: string }[] }
  partProfile?: { parts?: Part[] }
  /** Which layers are drawn only inside others (docs/format.md §5.15). */
  drawing?: { clips?: { layers: string[], inside?: string[] }[] }
  editRecord?: EditRecord
  editBase?: string
}

/**
 * Whether `found`, the package named as what `edited` was made on, is of the same figure here. One
 * brought in from elsewhere names its set's own picture, while the package it was made on, when that
 * is on this site too, is another set's.
 */
export function isBaseOf(found: { sourceMasterAssetId?: string }, edited: { sourceMasterAssetId?: string }): boolean {
  return found.sourceMasterAssetId === edited.sourceMasterAssetId
}

/** One thing in the panel: a piece, or (on a package split the old way) a layer. */
export interface PieceRow {
  /** What a step names (docs/edit-record.md §2). */
  target: string
  role: EditableRole
  /** Its own name from the package's piece table, or the one it is given instead; absent, it has none. */
  label?: string
  /** 1-based among the rows of its role, when there are several. */
  ordinal?: number
  /** The package layers it is drawn as. */
  layers: string[]
  /** Split the old way with skin in it: shown, not changed. */
  holdsSkin: boolean
  /** How it moves now: its first moving part, when it has one. */
  motion?: Motion
  /** Its moving parts hang from different points or bones: only "as it is" and "still" are offered. */
  mixedParts: boolean
  /** Where a new moving part hangs from: the top middle of its first layer. */
  hangsFrom: [number, number]
  /** Its side on the picture (`L`/`R`), when its first layer has one. */
  side?: string
  /** The layers some of its own are drawn only inside of. */
  inside?: string[]
}

export interface Recolor {
  hue: number
  saturation: number
  lightness: number
  /** Made in the desktop studio (docs/edit-record.md §4.2): kept and drawn, not changed here. */
  tint?: Tint
}

/** A layer's picture drawn over (docs/edit-record.md §4.9): `of` is the fingerprint of the one it was made from. */
export interface Redrawn {
  of: string
  image: string
}

export interface Change {
  removed?: boolean
  /** What it is called from now on. Given in the desktop studio: kept and shown, not changed here. */
  name?: string
  /** Its layers drawn over, by the layer's name. Made in the desktop studio: kept, not changed here. */
  redrawn?: Record<string, Redrawn>
  recolor?: Recolor
  order?: { above: string } | { below: string }
  /** How it moves from now on; `null`: it does not move on its own. Absent: as it is. */
  motion?: Motion | null
  /** It was made still here, and not only read as such: the chains a loaded record gives it go too. */
  boneless?: true
  /** The steps of a loaded record that take its chains away with its being still: said only while it is. */
  unchained?: Bound[]
}

/**
 * The changes made, by target, and the steps of a loaded record that name nothing here. The steps
 * only the desktop studio makes (`add`, `assign`, `joint`, `hold`, an arm's picture drawn over, and `BOUND`)
 * are kept as they were, in the places the studio's record puts them: this page does not change them.
 */
export interface Draft {
  changes: Record<string, Change>
  unmatched: Step[]
  added?: Step[]
  assigned?: Step[]
  /** The arms' pictures drawn over (docs/edit-record.md §4.9). */
  arms?: Step[]
  /**
   * Which of an arm's pixels are a garment's (§4.11), so that its sleeve turns with it. The studio
   * finds them anew whenever it saves; nothing here can, so they stay as they were.
   */
  regions?: Region[]
  joints?: Step[]
  /** Where gestures hold her hands (§4.12). */
  holds?: Hold[]
  /** How she and what she wears move (`BOUND`). */
  bound?: Bound[]
}

export interface Region { op: 'region', target: string, layer: string, mask: string, x: number, y: number }

/** `target` is a gesture. */
export interface Hold { op: 'hold', target: string, side: string, [field: string]: unknown }

/**
 * How she and what she wears move, as the studio sets it (docs/edit-record.md §4.13–§4.17): a layer's
 * chains of joints, a lock's strands, a gesture's joints, her points, and a turn.
 */
const BOUND = ['chain', 'strands', 'arm', 'anchor', 'turn'] as const
export interface Bound { op: (typeof BOUND)[number], target: string, [field: string]: unknown }

export type Step =
  | { op: 'remove', target: string }
  | ({ op: 'recolor', target: string } & Recolor)
  | { op: 'order', target: string, above?: string, below?: string }
  | { op: 'motion', target: string, motion: Motion | null }
  /** `target` is a layer's name. */
  | { op: 'replace', target: string, of: string, image: string }
  | { op: 'rename', target: string, label: string }
  | Region
  | Hold
  | Bound
  /** Made in the desktop studio (docs/edit-record.md §4.5–§4.7); kept here as they are. */
  | { op: 'add' | 'assign' | 'joint', target: string, [field: string]: unknown }

export interface EditRecord {
  recordVersion: 1
  basis: { sourceMasterAssetId: string }
  steps: Step[]
}

function isEditable(role: string | undefined): role is EditableRole {
  return (EDITABLE_ROLES as readonly string[]).includes(role ?? '')
}

/** The pieces of `playback` one may change, in the order the package draws them. */
export function pieceRows(playback: Playback): PieceRow[] {
  const pieces = (playback.version ?? 0) >= PIECES_VERSION
  const table = new Map((playback.pieces?.pieces ?? []).map(piece => [piece.id, piece]))
  const rows = new Map<string, PieceRow>()
  /** Rows of layers that name no piece. */
  const coarse = new Set<string>()
  for (const layer of playback.layers) {
    if (!isEditable(layer.role)) continue
    const piece = pieces ? layer.piece : undefined
    if (piece !== undefined && table.get(piece)?.kind === 'body') continue
    const target = piece ?? layer.name.split('.')[0]
    if (piece === undefined) coarse.add(target)
    const row = rows.get(target)
    if (row) {
      row.layers.push(layer.name)
      continue
    }
    rows.set(target, {
      target,
      role: layer.role,
      label: piece === undefined ? undefined : table.get(piece)?.label,
      layers: [layer.name],
      holdsSkin: piece === undefined && HOLDS_SKIN.includes(layer.role),
      mixedParts: false,
      hangsFrom: [Math.round((layer.x ?? 0) + (layer.w ?? 0) / 2), Math.round(layer.y ?? 0)],
      side: layer.side ?? undefined,
    })
  }
  // On a package split the old way, a target that is a role's own name is the whole coarse class
  // to the edit program (docs/edit-record.md §2): every layer of that role that names no piece.
  for (const row of rows.values()) {
    if (!coarse.has(row.target) || row.target !== row.role) continue
    for (const [target, other] of rows) {
      if (other === row || other.role !== row.role || !coarse.has(target)) continue
      row.layers.push(...other.layers)
      rows.delete(target)
    }
  }
  const all = [...rows.values()]
  const parts = (playback.partProfile?.parts ?? []).filter(isMotion)
  for (const row of all) {
    // A merged coarse row: the edit program's first layer is the first in drawing order.
    const first = playback.layers.find(layer => row.layers.includes(layer.name))
    if (first) {
      row.hangsFrom = [Math.round((first.x ?? 0) + (first.w ?? 0) / 2), Math.round(first.y ?? 0)]
      row.side = first.side ?? undefined
    }
    const own = parts.filter(part => part.layer != null && row.layers.includes(part.layer))
    if (own.length > 0) row.motion = motionOf(own[0])
    row.mixedParts = new Set(own.map(part => `${part.bone}|${part.anchor[0]}|${part.anchor[1]}`)).size > 1
  }
  for (const { layers, inside } of (playback.version ?? 0) >= DRAWING_VERSION ? playback.drawing?.clips ?? [] : []) {
    if (!inside) continue
    for (const row of all) {
      if (row.layers.some(layer => layers.includes(layer))) row.inside = [...row.inside ?? [], ...inside]
    }
  }
  for (const role of EDITABLE_ROLES) {
    const same = all.filter(row => row.role === role && row.label === undefined)
    if (same.length > 1) same.forEach((row, index) => { row.ordinal = index + 1 })
  }
  return all
}

const ARM_ROLES: readonly string[] = ['handwear', 'arm-variant', 'arm-variant-hand']

/** The layers that are pictures of her arms: hanging, and as gestures hold them. No row has them. */
export function armLayers(playback: Playback): string[] {
  return playback.layers.filter(layer => ARM_ROLES.includes(layer.role ?? '')).map(layer => layer.name)
}

/** The layers that are her hair, whose strands the studio sets. No row has them. */
export function hairLayers(playback: Playback): string[] {
  return playback.layers.filter(({ role }) => role === 'front-hair' || role === 'back-hair').map(layer => layer.name)
}

const NO_SHIFT: Recolor = { hue: 0, saturation: 0, lightness: 0 }

function isMotion<T>(value: T): value is T & Motion {
  const motion = value as Partial<Motion> | null
  return typeof motion === 'object' && motion !== null && (MOTION_KINDS as readonly string[]).includes(motion.motion ?? '')
    && Array.isArray(motion.anchor) && typeof motion.bone === 'string' && typeof motion.material === 'string'
    && typeof motion.stiffness === 'number' && typeof motion.weight === 'number'
}

function motionOf(part: Motion): Motion {
  const { motion, anchor, bone, material, stiffness, weight } = part
  return { motion, anchor: [anchor[0], anchor[1]], bone, material, stiffness, weight }
}

/** The bone a piece of this role hangs from when it has no moving part yet (§5.10). */
function boneOf(row: PieceRow): string {
  const left = row.side === 'L'
  switch (row.role) {
    case 'headwear': case 'earwear': return 'head'
    case 'bottomwear': return 'hips'
    case 'legwear': return row.side === undefined ? 'hips' : left ? 'thighL' : 'thighR'
    case 'footwear': return row.side === undefined ? 'hips' : left ? 'footL' : 'footR'
    default: return 'chest'
  }
}

/** How springy and heavy each kind starts, close to what the vision model gives such parts. */
const START: Record<MotionKind, { material: string, stiffness: number, weight: number }> = {
  rigid: { material: 'solid', stiffness: 0.9, weight: 0.5 },
  sway: { material: 'cloth', stiffness: 0.5, weight: 0.5 },
  dangle: { material: 'metal', stiffness: 0.6, weight: 0.6 },
  flutter: { material: 'ribbon', stiffness: 0.2, weight: 0.25 },
}

/**
 * The motion a piece gets when one picks `kind` for it, from the motion it has in the draft (`from`)
 * or in the package: its anchor and bone kept, and its springs when the kind stays the same.
 */
export function motionFor(row: PieceRow, kind: MotionKind, from: Motion | undefined = row.motion): Motion {
  const start = START[kind]
  if (from) {
    const same = from.motion === kind
    return { ...from, motion: kind, stiffness: same ? from.stiffness : start.stiffness, weight: same ? from.weight : start.weight }
  }
  return { motion: kind, anchor: row.hangsFrom, bone: boneOf(row), material: start.material, stiffness: start.stiffness, weight: start.weight }
}

/** One step softer (`-1`) or stiffer (`1`); shares stay in 0…1. */
export function stiffer(motion: Motion, by: 1 | -1): Motion {
  const stiffness = Math.round(Math.min(1, Math.max(0, motion.stiffness + by * 0.15)) * 100) / 100
  return { ...motion, stiffness }
}

function isShift(recolor: Recolor | undefined): recolor is Recolor {
  return recolor !== undefined && (recolor.hue !== 0 || recolor.saturation !== 0 || recolor.lightness !== 0 || isTint(recolor.tint))
}

function isTint(tint: Tint | undefined): tint is Tint {
  return tint !== undefined && tint.strength > 0
}

/** A colour change as a step and the preview take it: a tint only when it does something. */
function shiftOf({ hue, saturation, lightness, tint }: Recolor): Recolor {
  return { hue, saturation, lightness, ...(isTint(tint) ? { tint: { color: tint.color, strength: tint.strength } } : {}) }
}

function isBound(step: Step): step is Bound {
  return (BOUND as readonly string[]).includes(step.op)
}

/**
 * Whether `step` is of a layer that is not here any more. Asked of a chain and a strand only: the other
 * kinds are kept, and saving says when one finds no layer.
 */
function isGone({ op, target }: Bound, { added, assigned }: Draft, rows: readonly PieceRow[], hair: readonly string[]): boolean {
  if (op === 'strands') return !hair.includes(target)
  return op === 'chain' && !rows.some(row => row.target === target || row.role === target || row.layers.includes(target))
    && ![...added ?? [], ...assigned ?? []].some(piece => piece.target === target)
}

function isStill(change: Change | undefined): boolean {
  return change?.motion === null || change?.motion?.motion === 'rigid'
}

/** `steps` with `step` in place of the one that says the same of the same thing, or last. */
function standing<T extends Step>(steps: readonly T[], step: T, same: (other: T) => boolean): T[] {
  const at = steps.findIndex(same)
  return at < 0 ? [...steps, step] : steps.map((other, index) => (index === at ? step : other))
}

/** The draft a stored record is, on these rows, `arms` (`armLayers`) and `hair` (`hairLayers`): a target's last step of each kind stands. */
export function draftFrom(record: EditRecord | undefined, rows: readonly PieceRow[], arms: readonly string[], hair: readonly string[] = []): Draft {
  const targets = new Set(rows.map(row => row.target))
  const draft: Draft = { changes: {}, unmatched: [] }
  for (const step of record?.steps ?? []) {
    // As the studio reads them: an addition placed above or below one piece; a joint, an arm's
    // picture and a gesture's hold once (the last given stands, where it first came).
    if (step.op === 'add' && (step.above !== undefined) !== (step.below !== undefined)) {
      draft.added = [...draft.added ?? [], step]
      continue
    }
    if (step.op === 'assign') {
      draft.assigned = [...draft.assigned ?? [], step]
      continue
    }
    if (step.op === 'joint') {
      draft.joints = standing(draft.joints ?? [], step, joint => joint.target === step.target)
      continue
    }
    if (step.op === 'hold') {
      draft.holds = standing(draft.holds ?? [], step, hold => hold.target === step.target && hold.side === step.side)
      continue
    }
    if (isBound(step) && !isGone(step, draft, rows, hair)) {
      draft.bound = [...draft.bound ?? [], step]
      continue
    }
    if (step.op === 'region' && targets.has(step.target) && arms.includes(step.layer)) {
      draft.regions = [...draft.regions ?? [], step]
      continue
    }
    if (step.op === 'replace' && arms.includes(step.target)) {
      draft.arms = standing(draft.arms ?? [], step, arm => arm.target === step.target)
      continue
    }
    if (step.op === 'add') {
      draft.unmatched.push(step)
      continue
    }
    const drawn = step.op === 'replace' ? rowOfLayer(rows, step.target) : undefined
    if (step.op === 'replace' && drawn) {
      const change = (draft.changes[drawn.target] ??= {})
      change.redrawn = { ...change.redrawn, [step.target]: { of: step.of, image: step.image } }
      continue
    }
    const known = step.op === 'motion' || step.op === 'remove' || step.op === 'recolor' || step.op === 'rename' || (step.op === 'order' && (step.above !== undefined || step.below !== undefined))
    if (!known || !targets.has(step.target)) {
      draft.unmatched.push(step)
      continue
    }
    const change = (draft.changes[step.target] ??= {})
    if (step.op === 'motion') change.motion = isMotion(step.motion) ? motionOf(step.motion) : null
    else if (step.op === 'remove') change.removed = true
    else if (step.op === 'rename') change.name = step.label
    else if (step.op === 'recolor') change.recolor = shiftOf(step)
    else if (step.above !== undefined) change.order = { above: step.above }
    else if (step.below !== undefined) change.order = { below: step.below }
  }
  for (const { target, layers } of rows) {
    const change = draft.changes[target]
    if (change?.motion?.motion !== 'rigid') continue
    const own = (draft.bound ?? []).filter(step => step.op === 'chain' && (step.target === target || layers.includes(step.target)))
    if (own.length === 0 || own.some(step => step.chains)) continue
    change.unchained = own
    draft.bound = draft.bound?.filter(step => !own.includes(step))
  }
  return draft
}

/**
 * The whole record a draft is, in the desktop studio's order: pieces added and pixels moved into
 * pieces first (kept as loaded), then places, then how pieces move and their names, then what is
 * taken off (so a place or motion given against a piece taken off still finds it), then the layers
 * drawn over (§4.9: what painted in a hole must not be there before the step that makes the hole,
 * nor after a colour), her arms' after the pieces', then the sleeves marked in them (§4.11: a colour
 * before its mark does not reach the sleeve), then colours, then joints moved, hands held elsewhere
 * and how things move (kept as loaded), then the steps kept from the loaded record that name nothing
 * here. A target has at most one step of each kind (§4.2). A garment taken off has no sleeve marked:
 * it would be cleared out of the arm's picture, which has no arm drawn under it; and one taken off, or
 * made still here, has no chains, which would find nothing or swing it all the same.
 */
export function recordFrom(draft: Draft, rows: readonly PieceRow[], sourceMasterAssetId: string): EditRecord {
  const redrawn: Step[] = []
  const recolors: Step[] = []
  const renames: Step[] = []
  const orders: Step[] = []
  const motions: Step[] = []
  const unchained: Step[] = []
  const removed: PieceRow[] = []
  /** What is taken off, and what was made still here, with their layers. */
  const gone = new Set<string>()
  const still = new Set<string>()
  for (const row of rows) {
    const { target, layers } = row
    const change = draft.changes[target]
    if (!change) continue
    if (change.removed) {
      removed.push(row)
      for (const name of [target, ...layers]) gone.add(name)
      continue
    }
    if (change.boneless && isStill(change)) {
      for (const name of [target, ...layers]) still.add(name)
    }
    for (const layer of layers) {
      const picture = change.redrawn?.[layer]
      if (picture) redrawn.push({ op: 'replace', target: layer, ...picture })
    }
    if (change.name?.trim()) renames.push({ op: 'rename', target, label: change.name.trim() })
    if (isShift(change.recolor)) recolors.push({ op: 'recolor', target, ...shiftOf(change.recolor) })
    if (change.order) orders.push({ op: 'order', target, ...change.order })
    if (change.motion !== undefined) motions.push({ op: 'motion', target, motion: change.motion })
    if (change.motion?.motion === 'rigid') unchained.push(...change.unchained ?? [])
  }
  const regions = (draft.regions ?? []).filter(region => !draft.changes[region.target]?.removed)
  const steps = [
    ...draft.added ?? [],
    ...draft.assigned ?? [],
    ...orders,
    ...motions,
    ...renames,
    ...insideFirst(removed).map(({ target }): Step => ({ op: 'remove', target })),
    ...redrawn,
    ...draft.arms ?? [],
    ...regions,
    ...recolors,
    ...draft.joints ?? [],
    ...draft.holds ?? [],
    ...unchained,
    ...(draft.bound ?? []).filter(step => step.op !== 'chain' || !(gone.has(step.target) || (step.chains && still.has(step.target)))),
    ...draft.unmatched,
  ]
  return { recordVersion: 1, basis: { sourceMasterAssetId }, steps }
}

/** `rows` in their order, but each after those drawn only inside of it: it cannot be taken off while they are there (`holds-others`). */
function insideFirst(rows: readonly PieceRow[]): PieceRow[] {
  const ordered = new Set<PieceRow>()
  const met = new Set<PieceRow>()
  const put = (row: PieceRow) => {
    if (met.has(row)) return
    met.add(row)
    for (const other of rows) {
      if (other.inside?.some(layer => row.layers.includes(layer))) put(other)
    }
    ordered.add(row)
  }
  rows.forEach(put)
  return [...ordered]
}

/** What the player draws for a draft before it is saved (`Anime25DStage.previewEdits`). */
export function previewFrom(draft: Draft, rows: readonly PieceRow[], selected: string | null) {
  const hidden: string[] = []
  const recolor: ({ layers: string[] } & Recolor)[] = []
  for (const row of rows) {
    const change = draft.changes[row.target]
    if (change?.removed) hidden.push(...row.layers)
    else if (isShift(change?.recolor)) recolor.push({ layers: row.layers, ...shiftOf(change.recolor) })
  }
  const chosen = rows.find(row => row.target === selected)
  return { hidden, recolor, selected: chosen?.layers ?? [] }
}

/** The row a package layer is drawn for. */
export function rowOfLayer(rows: readonly PieceRow[], layer: string): PieceRow | undefined {
  return rows.find(row => row.layers.includes(layer))
}

/** `rows` under the names the draft gives them; a row not renamed is the same object. */
export function named(rows: readonly PieceRow[], changes: Draft['changes']): PieceRow[] {
  return rows.map((row) => {
    const name = changes[row.target]?.name?.trim()
    return name ? { ...row, label: name, ordinal: undefined } : row
  })
}

export function withChange(draft: Draft, target: string, change: Change | undefined): Draft {
  const changes = { ...draft.changes }
  if (change === undefined || (!change.removed && !isShift(change.recolor) && !change.order && change.motion === undefined && change.name === undefined && Object.keys(change.redrawn ?? {}).length === 0)) {
    delete changes[target]
  } else {
    const { boneless, ...said } = change
    changes[target] = isStill(change) && (boneless || change.motion !== draft.changes[target]?.motion) ? { ...said, boneless: true } : said
  }
  return { ...draft, changes }
}

/** Whether two drafts make the same record: what the save button asks. */
export function sameDraft(a: Draft, b: Draft, rows: readonly PieceRow[]): boolean {
  return canonical(recordFrom(a, rows, '').steps) === canonical(recordFrom(b, rows, '').steps)
}

/** JSON with every object's keys sorted: steps read back from a package come key-sorted. */
function canonical(value: unknown): string {
  return JSON.stringify(value, (_, inner) => inner && typeof inner === 'object' && !Array.isArray(inner)
    ? Object.fromEntries(Object.entries(inner).sort(([x], [y]) => (x < y ? -1 : 1)))
    : inner)
}

export { NO_SHIFT }
