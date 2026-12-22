// The figure at rest, drawn flat from its package: each layer's atlas cut in its place, in stacking
// order, as the player shows it before anything moves. The accessories panel draws it to pick
// pieces on and to show a draft before it is saved; nothing here draws, it only works out what to
// draw. Until the site's player can preview edits on the live figure (`previewEdits`), this is the
// preview; then the same `preview` goes to the stage instead.

/** A layer as the still reads it (docs/format.md §5.3). */
export interface StillLayer {
  name: string
  x: number
  y: number
  w: number
  h: number
  z?: number
  /** The look it shows in; absent: always. */
  fade?: string | null
  /** A gesture arm: hidden until raised. */
  armVariant?: unknown
  atlas: { x: number, y: number, w: number, h: number }
}

export interface StillPlayback {
  pixelCanvas: { width: number, height: number }
  layers: StillLayer[]
}

/** What a draft changes on the still: `previewFrom` in edits.ts. */
export interface StillPreview {
  hidden: readonly string[]
  recolor: readonly { layers: readonly string[], hue: number, saturation: number, lightness: number, tint?: Tint }[]
  selected: readonly string[]
}

/** Looks a layer shows in at rest: eyes open, mouth closed. Every other look waits for its moment. */
const REST_LOOKS: readonly string[] = ['eyeOpen', 'mouthClose']

function isLayer(value: unknown): value is StillLayer {
  const layer = value as Partial<StillLayer> | null
  const finite = (n: unknown) => typeof n === 'number' && Number.isFinite(n)
  return typeof layer === 'object' && layer !== null && typeof layer.name === 'string'
    && finite(layer.x) && finite(layer.y) && finite(layer.w) && finite(layer.h)
    && typeof layer.atlas === 'object' && layer.atlas !== null
    && finite(layer.atlas.x) && finite(layer.atlas.y) && finite(layer.atlas.w) && finite(layer.atlas.h)
}

/** The playback's still, or null when it is not one this can draw. */
export function stillOf(playback: unknown): StillPlayback | null {
  const read = playback as Partial<StillPlayback> | null
  const canvas = read?.pixelCanvas
  if (!canvas || !(canvas.width > 0) || !(canvas.height > 0) || !Array.isArray(read.layers)) return null
  const layers = read.layers.filter(isLayer)
  return layers.length > 0 ? { pixelCanvas: { width: canvas.width, height: canvas.height }, layers } : null
}

/** The layers shown at rest, back to front: by `z`, or by place where a layer has none (§5.3). */
export function restLayers(still: StillPlayback): StillLayer[] {
  return still.layers
    .map((layer, index) => ({ layer, index, z: typeof layer.z === 'number' ? layer.z : index }))
    .filter(({ layer }) => layer.armVariant === undefined && (layer.fade == null || REST_LOOKS.includes(layer.fade)))
    .sort((a, b) => a.z - b.z || a.index - b.index)
    .map(({ layer }) => layer)
}

/** A layer's cut in atlas pixels, as the player crops it: corner and size rounded, at least one. */
export function cutOf(layer: StillLayer, atlasWidth: number, atlasHeight: number) {
  return {
    x: Math.round(layer.atlas.x * atlasWidth),
    y: Math.round(layer.atlas.y * atlasHeight),
    w: Math.max(1, Math.round(layer.atlas.w * atlasWidth)),
    h: Math.max(1, Math.round(layer.atlas.h * atlasHeight)),
  }
}

/**
 * The atlas pixel under canvas point (`px`, `py`) for `layer`, or null when the point is outside
 * it.
 */
export function atlasPointOf(layer: StillLayer, px: number, py: number, atlasWidth: number, atlasHeight: number) {
  if (!(px >= layer.x && py >= layer.y && px < layer.x + layer.w && py < layer.y + layer.h)) return null
  const cut = cutOf(layer, atlasWidth, atlasHeight)
  return {
    x: Math.min(cut.x + cut.w - 1, Math.floor(cut.x + ((px - layer.x) / layer.w) * cut.w)),
    y: Math.min(cut.y + cut.h - 1, Math.floor(cut.y + ((py - layer.y) / layer.h) * cut.h)),
  }
}

/**
 * The front-most layer drawn at (`px`, `py`) among those `pickable`, past hidden ones and through
 * any other in front (an earring is picked through the hair over it). `alphaAt` reads the atlas.
 */
export function pickAt(
  layers: readonly StillLayer[],
  px: number,
  py: number,
  atlas: { width: number, height: number, alphaAt: (x: number, y: number) => number },
  pickable: (layer: string) => boolean,
  hidden: readonly string[],
): string | null {
  for (let index = layers.length - 1; index >= 0; index--) {
    const layer = layers[index]
    if (!pickable(layer.name) || hidden.includes(layer.name)) continue
    const at = atlasPointOf(layer, px, py, atlas.width, atlas.height)
    if (at && atlas.alphaAt(at.x, at.y) > 16) return layer.name
  }
  return null
}

/** A colour the pixels are multiplied by: `#rrggbb`, and how much of it in percent, 0…100. */
export interface Tint {
  color: string
  strength: number
}

type Factors = [number, number, number]

const UNTINTED: Factors = [1, 1, 1]

/** What a tint multiplies red, green and blue by: `1 − s·(1 − c)`. */
export function tintFactors({ color, strength }: Tint): Factors {
  const factor = (at: number) => 1 - strength / 100 * (1 - Number.parseInt(color.slice(at, at + 2), 16) / 255)
  return [factor(1), factor(3), factor(5)]
}

/** Moves `value` (0…1) the given percent of the way toward 1 (+) or 0 (−). */
function toward(value: number, percent: number): number {
  const amount = percent / 100
  return amount >= 0 ? value + (1 - value) * amount : value * (1 + amount)
}

function channel(p: number, q: number, t: number): number {
  const turned = t < 0 ? t + 1 : t > 1 ? t - 1 : t
  if (turned < 1 / 6) return p + (q - p) * 6 * turned
  if (turned < 0.5) return q
  if (turned < 2 / 3) return p + (q - p) * (2 / 3 - turned) * 6
  return p
}

function byte(value: number): number {
  return Math.min(255, Math.max(0, Math.round(value * 255)))
}

/**
 * One pixel's colour shifted as a `recolor` step shifts it (docs/edit-record.md §4.2, the edit
 * program's `recolor.rs`, step for step): a grey keeps no hue, only its lightness moves. `by` is
 * what the tint multiplies each channel by once shifted (`tintFactors`), before it is rounded.
 */
export function shiftPixel(r8: number, g8: number, b8: number, hue: number, saturation: number, lightness: number, by: Factors = UNTINTED): [number, number, number] {
  const [r, g, b] = shifted(r8, g8, b8, hue, saturation, lightness)
  return [byte(r * by[0]), byte(g * by[1]), byte(b * by[2])]
}

function shifted(r8: number, g8: number, b8: number, hue: number, saturation: number, lightness: number): Factors {
  const [r, g, b] = [r8 / 255, g8 / 255, b8 / 255]
  const max = Math.max(r, g, b)
  const min = Math.min(r, g, b)
  const light = (max + min) / 2
  const spread = max - min
  if (spread === 0) {
    const grey = toward(light, lightness)
    return [grey, grey, grey]
  }
  const sat = light > 0.5 ? spread / (2 - max - min) : spread / (max + min)
  let h = (max === r ? (g - b) / spread + (g < b ? 6 : 0) : max === g ? (b - r) / spread + 2 : (r - g) / spread + 4) / 6
  h += hue / 360
  h -= Math.floor(h)
  const s = toward(sat, saturation)
  const l = toward(light, lightness)
  if (s === 0) return [l, l, l]
  const q = l < 0.5 ? l * (1 + s) : l + s - l * s
  const p = 2 * l - q
  return [channel(p, q, h + 1 / 3), channel(p, q, h), channel(p, q, h - 1 / 3)]
}

/** Shifts every pixel of `data` (straight RGBA) with alpha above 0, in place. */
export function shiftPixels(data: Uint8ClampedArray, hue: number, saturation: number, lightness: number, tint?: Tint): void {
  const by = tint ? tintFactors(tint) : UNTINTED
  for (let at = 0; at < data.length; at += 4) {
    if (data[at + 3] === 0) continue
    const [r, g, b] = shiftPixel(data[at], data[at + 1], data[at + 2], hue, saturation, lightness, by)
    data[at] = r
    data[at + 1] = g
    data[at + 2] = b
  }
}
