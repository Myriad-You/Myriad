import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { describe, it } from 'node:test'
import { SETTING_DEFAULT_NOTICE_KEYS } from '../settingDefaultChanges'
import { AGENT_UI_RESET_KEYS, ALL_OWNED_UI_BAG_KEYS } from '../uiBagOwnership'
import { AGENT_GATE_AI_KEYS } from './agentBagSlice'
import { AGENT_AI_FIELD_KEYS } from './defaultFieldValues'

/** Written by the backend's test; it fails when the server's defaults change. */
const CONTRACT = JSON.parse(
  readFileSync(
    new URL('../../../../../shared/config_reset_keys.json', import.meta.url),
    'utf8',
  ),
) as {
  ai_config: string[]
  platforms: Record<string, string[]>
  tripo_config: string[]
  ui_config: string[]
}

function sorted(keys: Iterable<string>): string[] {
  return [...new Set(keys)].sort()
}

describe('reset keys shared with the server', () => {
  it('owns exactly the UI settings the server has defaults for', () => {
    assert.deepEqual(
      sorted([...ALL_OWNED_UI_BAG_KEYS, ...AGENT_UI_RESET_KEYS]),
      sorted(CONTRACT.ui_config),
    )
  })

  it('resets only AI settings the server has defaults for', () => {
    const known = new Set(CONTRACT.ai_config)
    const used = [
      ...AGENT_AI_FIELD_KEYS,
      ...AGENT_GATE_AI_KEYS,
      ...SETTING_DEFAULT_NOTICE_KEYS,
    ]
    assert.deepEqual(
      used.filter((key) => !known.has(key)),
      [],
    )
  })
})
