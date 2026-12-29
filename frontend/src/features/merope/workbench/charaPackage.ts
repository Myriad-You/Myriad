// A finished figure in one file, `.chara`: a zip with `manifest.json` and `atlas.png` at its root.
// It is read here before anything is sent, so the wardrobe knows which kind of set it makes and a
// file that is none is said at once; the server checks it again. The file carries no portrait: the
// figure at rest, drawn from its own package, is sent beside it and becomes the set's picture.
import type { MeropeRigManifest } from '@myriad/figure/rig'
import type { StillPlayback } from './pieces/still'
import { isLiveMeropeManifest } from '@myriad/figure/rig'
import { MeropeApiError } from '../api'
import { cutOf, restLayers, stillOf } from './pieces/still'

export interface CharaFigure {
  /** The file as chosen. */
  file: Blob
  fullBody: boolean
  /** The figure at rest. */
  picture: Blob
}

/** The picture's longer side, at most: a full figure's canvas can be far larger than any page shows. */
const PICTURE_SIDE = 2048
/** What the server takes as a picture. */
const PICTURE_BYTES = 10 * 1024 * 1024

/** The most the server takes as a `.chara`. */
const FILE_BYTES = 80 * 1024 * 1024

const refused = (code: 'chara_invalid' | 'chara_unsupported' | 'chara_too_large') => new MeropeApiError(code, 400, code)

/** The two files of a `.chara`, the manifest checked to be one this site plays. */
export async function unpackChara(bytes: ArrayBuffer): Promise<{
  manifest: MeropeRigManifest
  still: StillPlayback
  atlas: Uint8Array<ArrayBuffer>
}> {
  const JSZip = (await import('jszip')).default
  let manifest: unknown
  let atlas: Uint8Array<ArrayBuffer>
  try {
    const zip = await JSZip.loadAsync(bytes)
    const files = [zip.file('manifest.json'), zip.file('atlas.png')] as const
    if (!files[0] || !files[1]) throw refused('chara_invalid')
    manifest = JSON.parse(await files[0].async('string'))
    atlas = new Uint8Array(await files[1].async('arraybuffer'))
  } catch {
    throw refused('chara_invalid')
  }
  manifest = withAtlasBeside(manifest, sizeOf(atlas))
  if (!isLiveMeropeManifest(manifest)) throw refused('chara_unsupported')
  const still = stillOf(manifest.anime25dPlayback)
  if (!still) throw refused('chara_unsupported')
  return { manifest, still, atlas }
}

/** A PNG's size, from its header. */
function sizeOf(png: Uint8Array<ArrayBuffer>): { width: number, height: number } {
  const view = new DataView(png.buffer, png.byteOffset, png.byteLength)
  if (png.length < 24 || view.getUint32(0) !== 0x89504E47 || view.getUint32(12) !== 0x49484452) throw refused('chara_invalid')
  return { width: view.getUint32(16), height: view.getUint32(20) }
}

/**
 * The atlas is the one in the file, whatever address its maker served it at (the player refuses one
 * outside this site) and whatever size its maker named, which players do not go by. The server
 * keeps the same.
 */
function withAtlasBeside(manifest: unknown, size: { width: number, height: number }): unknown {
  const textures = (manifest as { textures?: unknown } | null)?.textures
  if (!Array.isArray(textures)) return manifest
  return { ...manifest as object, textures: textures.map(texture => ({ ...texture, ...size, url: '/atlas.png' })) }
}

/** Reads a chosen `.chara` and draws its figure at rest. */
export async function readChara(file: Blob): Promise<CharaFigure> {
  if (file.size > FILE_BYTES) throw refused('chara_too_large')
  const { manifest, still, atlas } = await unpackChara(await file.arrayBuffer())
  let image: ImageBitmap
  try {
    image = await createImageBitmap(new Blob([atlas], { type: 'image/png' }))
  } catch {
    throw refused('chara_invalid')
  }
  try {
    return { file, fullBody: manifest.profile === 'fullBody', picture: await drawAtRest(still, image) }
  } finally {
    image.close()
  }
}

/** On white, as a portrait has a plain backdrop. */
async function drawAtRest(still: StillPlayback, atlas: ImageBitmap): Promise<Blob> {
  const { width, height } = still.pixelCanvas
  const scale = Math.min(1, PICTURE_SIDE / Math.max(width, height))
  const canvas = document.createElement('canvas')
  canvas.width = Math.max(1, Math.round(width * scale))
  canvas.height = Math.max(1, Math.round(height * scale))
  const context = canvas.getContext('2d')
  if (!context) throw refused('chara_unsupported')
  context.fillStyle = '#fff'
  context.fillRect(0, 0, canvas.width, canvas.height)
  context.imageSmoothingQuality = 'high'
  context.scale(canvas.width / width, canvas.height / height)
  for (const layer of restLayers(still)) {
    const cut = cutOf(layer, atlas.width, atlas.height)
    context.drawImage(atlas, cut.x, cut.y, cut.w, cut.h, layer.x, layer.y, layer.w, layer.h)
  }
  const encode = (type: string, quality?: number) =>
    new Promise<Blob | null>((resolve) => { canvas.toBlob(resolve, type, quality) })
  const png = await encode('image/png')
  const picture = png && png.size <= PICTURE_BYTES ? png : await encode('image/jpeg', 0.92)
  if (!picture) throw refused('chara_unsupported')
  return picture
}
