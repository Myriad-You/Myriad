import type { Config, ConfigField } from './types'
import assert from 'node:assert/strict'
import { describe, it } from 'node:test'
import {
  agentSlicePersistPayload,
  omitAgentOwnedFields,
  pickAgentSlice,
  resetAgentSlice,
} from './agentBagSlice.ts'

function field(key: string, value = 'custom'): ConfigField {
  return {
    key,
    value,
    label: key,
    field_type: 'text',
    required: false,
    placeholder: '',
  }
}

function config(): Config {
  return {
    defaults: {
      platforms: {},
      auto_fetch: { enabled: false, interval_hours: 24 },
      ai_config: {
        qq_bot_enabled: 'server-off',
        telegram_bot_token: '',
        lite_ai_model: 'must not be applied',
      },
      tripo_config: {},
      ui_config: {
        merope_enabled: 'server-off',
        merope_speech_enabled: 'false',
      },
    },
    platforms: [],
    auto_fetch: { enabled: false, interval_hours: 24 },
    ai_config: {
      config_fields: [
        field('gemini_model'),
        field('lite_ai_model', 'lite/model'),
        field('pro_enabled', 'true'),
        field('qq_bot_enabled', 'true'),
        field('telegram_bot_token', 'secret'),
      ],
    },
    tripo_config: { config_fields: [] },
    ui_config: {
      config_fields: [
        field('site_title', 'Myriad'),
        field('merope_enabled', 'true'),
        field('merope_speech_enabled', 'true'),
      ],
    },
  }
}

describe('agent bag slice', () => {
  it('picks Agent-owned keys plus read-only model gates', () => {
    const slice = pickAgentSlice(config())
    assert.deepEqual(
      slice.aiFields.map((item) => item.key),
      ['lite_ai_model', 'pro_enabled', 'qq_bot_enabled', 'telegram_bot_token'],
    )
    assert.deepEqual(
      slice.uiFields.map((item) => item.key),
      ['merope_enabled', 'merope_speech_enabled'],
    )
  })

  it('persists only Agent-owned keys so site title and models stay put', () => {
    const payload = agentSlicePersistPayload(pickAgentSlice(config()))
    assert.deepEqual(payload.platforms, [])
    assert.equal('auto_fetch' in payload, false)
    assert.deepEqual(
      payload.ai_config.config_fields.map((item) => item.key),
      ['qq_bot_enabled', 'telegram_bot_token'],
    )
    assert.deepEqual(
      payload.ui_config.config_fields.map((item) => item.key),
      ['merope_enabled', 'merope_speech_enabled'],
    )
  })

  it('resets Agent keys to the server defaults and leaves Lite/Pro gates alone', () => {
    const reset = resetAgentSlice(pickAgentSlice(config()))
    assert.equal(
      reset.aiFields.find((item) => item.key === 'qq_bot_enabled')?.value,
      'server-off',
    )
    assert.equal(
      reset.aiFields.find((item) => item.key === 'telegram_bot_token')?.value,
      '',
    )
    assert.equal(
      reset.aiFields.find((item) => item.key === 'lite_ai_model')?.value,
      'lite/model',
    )
    assert.equal(
      reset.uiFields.find((item) => item.key === 'merope_enabled')?.value,
      'server-off',
    )
  })

  it('refuses to reset without the server defaults, leaving the slice as it was', () => {
    const initial = config()
    delete initial.defaults
    const slice = pickAgentSlice(initial)
    assert.throws(() => resetAgentSlice(slice), /qq_bot_enabled/)
    assert.equal(
      slice.aiFields.find((item) => item.key === 'qq_bot_enabled')?.value,
      'true',
    )
  })

  it('strips Agent keys from the site bag so /config cannot rewrite them', () => {
    const next = omitAgentOwnedFields(config())
    assert.deepEqual(
      next.ai_config.config_fields.map((item) => item.key),
      ['gemini_model', 'lite_ai_model', 'pro_enabled'],
    )
    assert.deepEqual(
      next.ui_config.config_fields.map((item) => item.key),
      ['site_title'],
    )
    assert.equal(next.ui_config.config_fields[0]?.value, 'Myriad')
  })
})
