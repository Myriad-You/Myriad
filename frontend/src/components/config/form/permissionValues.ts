import type { PermissionConfigValues } from './types'

/** One side of `GET /api/config/permissions`: its `config`, or its `defaults`. */
export interface PermissionSnapshot {
  user: Record<string, boolean | undefined>
  guest: Record<string, boolean | undefined>
  user_ai_quota: AiQuota
  guest_ai_quota: AiQuota
}

interface AiQuota {
  daily_calls: number
  daily_tokens: number
  cooldown_seconds: number
}

/** What the permissions page edits, with the server's defaults for a reset. */
export interface PermissionDraft {
  values: PermissionConfigValues
  /** The factory delegation and quotas; only admins receive them. */
  defaults?: PermissionConfigValues
}

/** Delegations a newer server may add read as closed on an older one. */
export function permissionValues(
  snapshot: PermissionSnapshot,
): PermissionConfigValues {
  const { guest, user, user_ai_quota, guest_ai_quota } = snapshot
  return {
    user_perm_ai_generate: user.ai_generate ?? false,
    user_perm_ai_analyze: user.ai_analyze ?? false,
    user_perm_ai_chat: user.ai_chat ?? false,
    user_perm_network_fetch: user.network_fetch ?? false,
    user_perm_component_theme: user.component_theme ?? false,
    user_perm_shortcut_register: user.shortcut_register ?? false,
    user_perm_event_publish: user.event_publish ?? false,
    user_perm_ai_image: user.ai_image ?? false,
    user_perm_ai_search: user.ai_search ?? false,
    user_perm_3d_generate: user.three_d_generate ?? false,
    user_perm_scheduler_register: user.scheduler_register ?? false,
    user_perm_speech_tts: user.speech_tts ?? false,
    user_perm_speech_asr: user.speech_asr ?? false,
    user_perm_storage_write: user.storage_write ?? false,
    user_perm_federation_post: user.federation_post ?? false,
    user_perm_federation_channel: user.federation_channel ?? false,
    user_perm_federation_room: user.federation_room ?? false,
    user_perm_phantasi_comment_write: user.phantasi_comment_write ?? false,
    guest_perm_ai_generate: guest.ai_generate ?? false,
    guest_perm_ai_analyze: guest.ai_analyze ?? false,
    guest_perm_ai_chat: guest.ai_chat ?? false,
    guest_perm_network_fetch: guest.network_fetch ?? false,
    guest_perm_event_publish: guest.event_publish ?? false,
    guest_perm_ai_image: guest.ai_image ?? false,
    guest_perm_ai_search: guest.ai_search ?? false,
    guest_perm_storage_write: guest.storage_write ?? false,
    user_ai_daily_calls: user_ai_quota.daily_calls,
    user_ai_daily_tokens: user_ai_quota.daily_tokens,
    user_ai_cooldown_seconds: user_ai_quota.cooldown_seconds,
    guest_ai_daily_calls: guest_ai_quota.daily_calls,
    guest_ai_daily_tokens: guest_ai_quota.daily_tokens,
    guest_ai_cooldown_seconds: guest_ai_quota.cooldown_seconds,
  }
}

/** Throws, writing nothing, when the server sent no defaults. */
export function resetPermissions(
  saved: PermissionDraft | null,
  scope: string,
): PermissionDraft | null | undefined {
  if (!saved || (scope !== 'permissions' && scope !== 'all')) return undefined
  if (!saved.defaults) throw new Error('No permission defaults from the server')
  return { ...saved, values: structuredClone(saved.defaults) }
}

/** Only the values that changed since the last load or save. */
export function permissionPatch(
  draft: PermissionConfigValues,
  saved: PermissionConfigValues | undefined,
): Record<string, boolean | number> {
  return Object.fromEntries(
    Object.entries(draft).filter(([key, value]) => saved?.[key] !== value),
  )
}
