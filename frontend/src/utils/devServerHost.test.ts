import assert from 'node:assert/strict'
import { test } from 'node:test'
import { devServerHost } from '../../scripts/vite/devHost.mjs'

test('the dev server listens on this machine only, unless the LAN is asked for', () => {
  assert.equal(devServerHost({}), 'localhost')
  assert.equal(devServerHost({ MYRIAD_DEV_LAN: '0' }), 'localhost')
  assert.equal(devServerHost({ MYRIAD_DEV_LAN: 'true' }), 'localhost')
  assert.equal(devServerHost({ MYRIAD_DEV_LAN: '1' }), true)
})
