import assert from 'node:assert/strict'
import test from 'node:test'
import { studioConnectionCode } from './studioConnection'

test('a connection code is the site address and the key in one line', () => {
  assert.equal(studioConnectionCode('https://site.example', 'mfs_1'), 'https://site.example#mfs_1')
  assert.equal(studioConnectionCode('http://localhost:1102/', 'mfs_1'), 'http://localhost:1102#mfs_1')
})
