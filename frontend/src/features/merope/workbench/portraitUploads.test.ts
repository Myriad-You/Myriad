import type { WardrobeItem } from '../persona/wardrobe'
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { ApiError, apiService } from '../../../services/api'
import { portraitUploads } from './portraitUploads.ts'

const item = { id: 'new' } as WardrobeItem
const figure = { file: new Blob(['zip']), picture: new Blob(['png']), fullBody: false }

/** Brings a figure in, the server answering `post`, the persona not readable after. */
async function bringIn(post: () => Promise<unknown>) {
  const did: string[] = []
  const said = (name: string) => async (what: unknown, more?: unknown) => {
    did.push([name, typeof what === 'string' ? what : (what as WardrobeItem)?.id, more && JSON.stringify(more)].filter(Boolean).join(' '))
  }
  const uploads = portraitUploads({
    loadFace: async () => {},
    reload: async () => { throw new Error('offline') },
    voidSticker: () => {},
    applyVisualFromPortrait: async () => {},
    addOutfit: said('add'),
    deleteOutfit: said('delete'),
    fillOutfit: said('fill'),
    manage: said('manage'),
  })
  const real = apiService.post
  apiService.post = post as typeof apiService.post
  try {
    await uploads.createOutfitFromChara(item, figure)
  } catch {
    did.push('failed')
  } finally {
    apiService.post = real
  }
  return did
}

test('a figure taken stays in the wardrobe though the persona cannot be read again', async () => {
  assert.deepEqual(await bringIn(async () => ({ portraitUrl: '/p', assetId: 'r' })), [
    'add new {"wear":false}',
    'fill new {"portraitAssetId":"/p","rigAssetId":"r"}',
    'manage new',
  ])
})

test('a figure refused leaves no empty set', async () => {
  assert.deepEqual(await bringIn(async () => { throw new Error('refused') }), ['add new {"wear":false}', 'delete new', 'failed'])
})

test('a set filled elsewhere meanwhile is not thrown away', async () => {
  const filled = new ApiError('taken', 409, 'chara_outfit_taken', undefined, undefined, { error: 'taken', code: 'chara_outfit_taken' })
  assert.deepEqual(await bringIn(async () => { throw filled }), ['add new {"wear":false}', 'failed'])
})
