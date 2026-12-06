import type { ConfigField } from './types'

export const AGENT_AI_FIELD_KEYS = new Set([
  'qq_bot_enabled',
  'qq_bot_app_id',
  'qq_bot_app_secret',
  'qq_bot_groups_enabled',
  'qq_bot_group_ids',
  'telegram_bot_enabled',
  'telegram_bot_token',
  'discord_bot_enabled',
  'discord_bot_token',
  'discord_bot_hear_other_bots',
  'feishu_bot_enabled',
  'feishu_bot_app_id',
  'feishu_bot_app_secret',
  'onebot_bot_enabled',
  'onebot_bot_groups_enabled',
  'onebot_bot_group_ids',
  'onebot_bot_ws_url',
  'onebot_bot_access_token',
])

/**
 * Set `fields` (only `onlyKeys`, when given) to the server's defaults. The
 * defaults come from `GET /api/config`; a field without one is never guessed
 * or cleared, the whole reset fails instead.
 */
export function mapConfigFields(
  fields: ConfigField[],
  defaults: Readonly<Record<string, string>> | undefined,
  onlyKeys?: ReadonlySet<string>,
): ConfigField[] {
  return fields.map((field) => {
    if (onlyKeys && !onlyKeys.has(field.key)) return field
    const value =
      defaults && Object.hasOwn(defaults, field.key)
        ? defaults[field.key]
        : undefined
    if (value === undefined) {
      throw new Error(`No default from the server for ${field.key}`)
    }
    return { ...field, value }
  })
}
