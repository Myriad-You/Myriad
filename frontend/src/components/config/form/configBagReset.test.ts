import type { Config, ConfigField } from './types'
import assert from 'node:assert/strict'
import { describe, it } from 'node:test'
import { resetConfigBag } from './configBagReset'
import { createConfigDomain, executeConfigOperations } from './configDomain'

function fields(...keys: string[]): ConfigField[] {
  return keys.map((key) => ({
    key,
    value: 'custom',
    label: key,
    field_type: 'text',
    required: false,
    placeholder: '',
  }))
}
function config(): Config {
  return {
    // Values unlike any the frontend could know, so a pass proves they came
    // from here and not from a table of its own.
    defaults: {
      platforms: {
        Steam: {
          enabled: false,
          has_token: false,
          config_fields: { username: 'server-steam-user' },
        },
      },
      auto_fetch: { enabled: false, interval_hours: 48 },
      ai_config: {
        ai_model: 'server/model',
        qq_bot_enabled: 'server-off',
      },
      tripo_config: { tripo_enabled: 'server-off', tripo_model: 'server-3d' },
      ui_config: {
        site_title: 'server-title',
        proxy_url: '',
        outbound_fake_ip_ranges: '',
        music_source: 'server-music',
        merope_enabled: 'false',
        analytics_enabled: 'true',
      },
    },
    platforms: [
      {
        name: 'Steam',
        enabled: true,
        has_token: true,
        config_fields: fields('username'),
        description: '',
        icon: '',
      },
    ],
    auto_fetch: { enabled: true, interval_hours: 1 },
    ui_config: {
      config_fields: fields(
        'base_url',
        'site_title',
        'proxy_url',
        'outbound_fake_ip_ranges',
        'music_source',
        'merope_enabled',
        'analytics_enabled',
      ),
    },
    ai_config: { config_fields: fields('ai_model', 'qq_bot_enabled') },
    tripo_config: { config_fields: fields('tripo_enabled', 'tripo_model') },
  }
}
function value(
  bag: Config,
  group: 'ui_config' | 'ai_config' | 'tripo_config',
  key: string,
) {
  return bag[group].config_fields.find((field) => field.key === key)?.value
}

describe('config bag reset ownership', () => {
  it('lab resets only Tripo, while AI leaves Agent-owned fields alone', () => {
    const initial = config()
    const lab = resetConfigBag(initial, 'lab')!
    assert.ok(lab)
    assert.equal(value(lab, 'tripo_config', 'tripo_enabled'), 'server-off')
    assert.equal(value(lab, 'tripo_config', 'tripo_model'), 'server-3d')
    assert.deepEqual(lab.ai_config, initial.ai_config)
    assert.deepEqual(lab.ui_config, initial.ui_config)
    const ai = resetConfigBag(initial, 'ai')!
    assert.ok(ai)
    assert.equal(value(ai, 'ai_config', 'ai_model'), 'server/model')
    assert.equal(value(ai, 'ai_config', 'qq_bot_enabled'), 'custom')
    assert.equal(resetConfigBag(initial, 'agent'), undefined)
  })
  it('takes every value from the server, including fields this build has never seen', () => {
    const initial = config()
    initial.ai_config.config_fields = fields(
      'ai_model',
      'lite_ai_source',
      'future_model',
      'provider_future_api_key',
    )
    initial.defaults!.ai_config = {
      ai_model: 'server/model',
      lite_ai_source: '',
      future_model: 'server/future',
      provider_future_api_key: '',
    }
    for (const scope of ['ai', 'all']) {
      const reset = resetConfigBag(initial, scope)!
      assert.ok(reset)
      assert.deepEqual(
        Object.fromEntries(
          reset.ai_config.config_fields.map(({ key, value }) => [key, value]),
        ),
        initial.defaults!.ai_config,
      )
    }
    assert.ok(
      initial.ai_config.config_fields.every(
        (field) => field.value === 'custom',
      ),
    )
  })
  it('platform reset takes the server defaults for each platform and auto-fetch', () => {
    const reset = resetConfigBag(config(), 'platforms')!
    assert.equal(reset.platforms[0].enabled, false)
    assert.equal(reset.platforms[0].has_token, false)
    assert.equal(reset.platforms[0].config_fields[0].value, 'server-steam-user')
    assert.deepEqual(reset.auto_fetch, { enabled: false, interval_hours: 48 })
  })
  it('refuses to reset, writing nothing, when the server sent no defaults', () => {
    for (const scope of ['ai', 'lab', 'basic', 'platforms', 'all']) {
      const initial = config()
      delete initial.defaults
      assert.throws(() => resetConfigBag(initial, scope), /server/)
      assert.equal(value(initial, 'ai_config', 'ai_model'), 'custom')
    }
  })
  it('refuses to clear a field the server has no default for', () => {
    const initial = config()
    initial.ai_config.config_fields.push(...fields('unknown_field'))
    assert.throws(() => resetConfigBag(initial, 'ai'), /unknown_field/)
    const platforms = config()
    platforms.platforms[0].name = 'Unknown'
    assert.throws(() => resetConfigBag(platforms, 'platforms'), /Unknown/)
  })
  it('full reset preserves the separately managed site URL and the input snapshot', () => {
    const initial = config()
    const reset = resetConfigBag(initial, 'all')!
    assert.ok(reset)
    assert.equal(value(reset, 'ui_config', 'base_url'), 'custom')
    assert.equal(value(reset, 'ui_config', 'merope_enabled'), 'custom')
    assert.equal(value(reset, 'ui_config', 'outbound_fake_ip_ranges'), '')
    assert.equal(value(reset, 'ui_config', 'site_title'), 'server-title')
    assert.equal(value(reset, 'ai_config', 'qq_bot_enabled'), 'custom')
    assert.equal(reset.platforms[0].enabled, false)
    assert.equal(reset.platforms[0].config_fields[0].value, 'server-steam-user')
    assert.equal(value(initial, 'ui_config', 'site_title'), 'custom')
    assert.equal(initial.platforms[0].enabled, true)
  })
  it('advanced reset clears fake-IP exceptions while other pages preserve them', () => {
    const initial = config()
    const advanced = resetConfigBag(initial, 'advanced')!
    assert.equal(value(advanced, 'ui_config', 'outbound_fake_ip_ranges'), '')
    const basic = resetConfigBag(initial, 'basic')!
    assert.equal(value(basic, 'ui_config', 'outbound_fake_ip_ranges'), 'custom')
    assert.equal(
      value(initial, 'ui_config', 'outbound_fake_ip_ranges'),
      'custom',
    )
  })
  it('actual bag arrays retain another page’s unsaved fields after page reset', async () => {
    const initial = config()
    const writes: Config[] = []
    const domain = createConfigDomain<Config | null>(() => ({
      id: 'bag',
      initial,
      ready: true,
      reset: resetConfigBag,
      persist: async (submitted) => {
        writes.push(submitted!)
        return submitted
      },
    }))
    domain.setDraft((draft) => ({
      ...draft!,
      ui_config: {
        config_fields: draft!.ui_config.config_fields.map((field) => ({
          ...field,
          value: field.key === 'proxy_url' ? 'unsaved proxy' : field.value,
        })),
      },
    }))
    await executeConfigOperations([domain], [domain.prepareReset('basic')!])
    assert.equal(value(writes[0], 'ui_config', 'proxy_url'), 'custom')
    assert.equal(
      value(domain.getSnapshot().draft!, 'ui_config', 'proxy_url'),
      'unsaved proxy',
    )
    assert.notEqual(
      value(domain.getSnapshot().draft!, 'ui_config', 'site_title'),
      'custom',
    )
    assert.equal(domain.getSnapshot().dirty, true)
  })
  it('pages with independent endpoints never acquire bag reset ownership', () => {
    for (const scope of [
      'oauth',
      'users',
      'permissions',
      'notifications',
      'federation',
      'about',
      'agent',
    ]) {
      assert.equal(resetConfigBag(config(), scope), undefined)
    }
  })
})
