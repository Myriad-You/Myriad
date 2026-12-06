import type { PermissionSnapshot } from './permissionValues'
import assert from 'node:assert/strict'
import { describe, it } from 'node:test'
import {
  permissionPatch,
  permissionValues,
  resetPermissions,
} from './permissionValues'

function snapshot(open: boolean, calls: number): PermissionSnapshot {
  return {
    user: { ai_chat: open, component_theme: open, three_d_generate: open },
    guest: { ai_chat: open },
    user_ai_quota: { daily_calls: calls, daily_tokens: 1, cooldown_seconds: 2 },
    guest_ai_quota: { daily_calls: 3, daily_tokens: 4, cooldown_seconds: 5 },
  }
}

describe('permission page values', () => {
  it('reads the server shape, closing delegations an older server does not send', () => {
    const values = permissionValues(snapshot(true, 77))
    assert.equal(values.user_perm_ai_chat, true)
    assert.equal(values.user_perm_3d_generate, true)
    assert.equal(values.guest_perm_ai_chat, true)
    assert.equal(values.user_perm_federation_post, false)
    assert.equal(values.user_ai_daily_calls, 77)
    assert.equal(values.guest_ai_cooldown_seconds, 5)
  })

  it('resets to the defaults the server sent, not to values of its own', () => {
    const saved = {
      values: permissionValues(snapshot(false, 10)),
      // Unlike any factory value, so a pass proves where it came from.
      defaults: permissionValues(snapshot(true, 4242)),
    }
    for (const scope of ['permissions', 'all']) {
      const reset = resetPermissions(saved, scope)!
      assert.deepEqual(reset.values, saved.defaults)
      assert.notEqual(reset.values, saved.defaults)
      assert.deepEqual(permissionPatch(reset.values, saved.values), {
        user_perm_ai_chat: true,
        user_perm_component_theme: true,
        user_perm_3d_generate: true,
        guest_perm_ai_chat: true,
        user_ai_daily_calls: 4242,
      })
    }
    assert.equal(resetPermissions(saved, 'ai'), undefined)
    assert.equal(resetPermissions(null, 'all'), undefined)
  })

  it('refuses to reset, writing nothing, when the server sent no defaults', () => {
    const saved = { values: permissionValues(snapshot(true, 10)) }
    assert.throws(() => resetPermissions(saved, 'permissions'), /server/)
    assert.equal(saved.values.user_perm_ai_chat, true)
  })
})
