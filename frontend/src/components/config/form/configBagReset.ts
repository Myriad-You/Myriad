import type { Config } from './types'
import {
  ADVANCED_RESET_KEYS,
  ALL_OWNED_UI_BAG_KEYS,
  MODULE_UI_RESET_KEYS,
  PLATFORMS_UI_RESET_KEYS,
  UI_RESET_KEYS,
} from '../uiBagOwnership'
import { AGENT_AI_FIELD_KEYS, mapConfigFields } from './defaultFieldValues'

const uiKeys: Record<string, readonly string[]> = {
  basic: UI_RESET_KEYS,
  platforms: PLATFORMS_UI_RESET_KEYS,
  modules: MODULE_UI_RESET_KEYS,
  advanced: ADVANCED_RESET_KEYS,
  all: ALL_OWNED_UI_BAG_KEYS,
}

/**
 * Transform only this page's fields to the server's defaults; the caller
 * supplies the persisted snapshot for writes. Throws, writing nothing, when
 * the server sent no default for a field the page owns.
 */
export function resetConfigBag(
  config: Config | null,
  scope: string,
): Config | null | undefined {
  if (!config || (!uiKeys[scope] && scope !== 'ai' && scope !== 'lab'))
    return undefined
  const next = structuredClone(config)
  const defaults = next.defaults
  if (uiKeys[scope]) {
    next.ui_config.config_fields = mapConfigFields(
      next.ui_config.config_fields,
      defaults?.ui_config,
      new Set(uiKeys[scope]),
    )
  }
  if (scope === 'all' || scope === 'platforms') {
    if (!defaults) throw new Error('No platform defaults from the server')
    next.auto_fetch = structuredClone(defaults.auto_fetch)
    next.platforms = next.platforms.map((platform) => {
      const factory = Object.hasOwn(defaults.platforms, platform.name)
        ? defaults.platforms[platform.name]
        : undefined
      if (!factory) {
        throw new Error(`No default from the server for ${platform.name}`)
      }
      return {
        ...platform,
        enabled: factory.enabled,
        has_token: factory.has_token,
        config_fields: mapConfigFields(
          platform.config_fields,
          factory.config_fields,
        ),
      }
    })
  }
  if (scope === 'all' || scope === 'ai') {
    const keys = new Set(
      next.ai_config.config_fields
        .map((field) => field.key)
        .filter((key) => !AGENT_AI_FIELD_KEYS.has(key)),
    )
    next.ai_config.config_fields = mapConfigFields(
      next.ai_config.config_fields,
      defaults?.ai_config,
      keys,
    )
  }
  if (scope === 'all' || scope === 'lab') {
    next.tripo_config.config_fields = mapConfigFields(
      next.tripo_config.config_fields,
      defaults?.tripo_config,
    )
  }
  return next
}
