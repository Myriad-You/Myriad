import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import JSZip from 'jszip'
import { userFacingError } from '../../../utils/userFacingError.ts'
import { MeropeApiError } from '../api.ts'
import { readChara, unpackChara } from './charaPackage.ts'

/** The small made-up figure the browser tests play, with an atlas and the one part a package needs. */
function manifest(): Record<string, unknown> {
  const synthetic = JSON.parse(readFileSync(new URL('../../../../tests/browser/fixture/synthetic-manifest.json', import.meta.url), 'utf8')) as Record<string, unknown>
  const corner = (x: number, y: number) => ({ position: { x, y }, uv: { x, y }, joints: [0, 0, 0, 0], weights: [1, 0, 0, 0] })
  // What names parts or places the made-up figure does not have.
  for (const key of ['rigIrVersion', 'outfitProfile', 'semanticAnchors', 'semantics']) delete synthetic[key]
  return {
    ...synthetic,
    textures: [{ id: 'atlas', url: 'asset://atlas', width: 8, height: 8 }],
    parts: [{ id: 'body', textureId: 'atlas', zIndex: 0, opacity: 1, vertices: [corner(0, 0), corner(1, 0), corner(0, 1)], indices: [0, 1, 2] }],
  }
}

async function zipped(files: Record<string, string | Uint8Array>): Promise<ArrayBuffer> {
  const zip = new JSZip()
  for (const [name, bytes] of Object.entries(files)) zip.file(name, bytes)
  return zip.generateAsync({ type: 'arraybuffer' })
}

/** As much of a PNG as says its size. */
function png(width: number, height: number): Uint8Array {
  const bytes = new Uint8Array(24)
  const view = new DataView(bytes.buffer)
  view.setUint32(0, 0x89504E47)
  view.setUint32(12, 0x49484452)
  view.setUint32(16, width)
  view.setUint32(20, height)
  return bytes
}

async function code(bytes: ArrayBuffer) {
  try {
    await unpackChara(bytes)
  } catch (error) {
    return error instanceof MeropeApiError ? error.code : error
  }
  return 'taken'
}

test('a character file gives its manifest, its figure at rest and its atlas', async () => {
  // Taller than the manifest says.
  const atlas = png(8, 12)
  const read = await unpackChara(await zipped({ 'manifest.json': JSON.stringify(manifest()), 'atlas.png': atlas }))
  assert.equal(read.manifest.profile ?? 'bust', 'bust')
  assert.ok(read.still.layers.length > 0)
  assert.deepEqual(read.atlas, atlas)
  assert.deepEqual([read.manifest.textures[0]?.width, read.manifest.textures[0]?.height], [8, 12])
})

test('a file that is none is told from one this site cannot play', async () => {
  const good = manifest()
  const atlas = png(8, 8)
  assert.equal(await code(new TextEncoder().encode('{}').buffer), 'chara_invalid')
  assert.equal(await code(await zipped({ 'manifest.json': JSON.stringify(good) })), 'chara_invalid')
  assert.equal(await code(await zipped({ 'manifest.json': 'not json', 'atlas.png': atlas })), 'chara_invalid')
  assert.equal(await code(await zipped({ 'manifest.json': JSON.stringify(good), 'atlas.png': new Uint8Array([1]) })), 'chara_invalid')
  const newer = { ...good, anime25dPlayback: { ...good.anime25dPlayback as object, version: 99 } }
  assert.equal(await code(await zipped({ 'manifest.json': JSON.stringify(newer), 'atlas.png': atlas })), 'chara_unsupported')
})

test('a file past the server\'s limit is refused before it is read', async () => {
  const huge = { size: 80 * 1024 * 1024 + 1 } as Blob
  await assert.rejects(readChara(huge), (error: MeropeApiError) => error.code === 'chara_too_large')
})

test('a refusal is told in the reader\'s words, without the server\'s', () => {
  const told = userFacingError(new MeropeApiError('The file is not a readable figure package', 400, 'chara_invalid'), 'fallback')
  assert.match(told, /\.chara/)
  assert.doesNotMatch(told, /readable figure package/)
})
