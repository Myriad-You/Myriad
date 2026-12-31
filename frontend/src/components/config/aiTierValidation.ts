import type { ConfigField } from './form/types'
import {
  apiFormatForSource,
  credentialModeForSource,
  isAgoraSource,
  isSupportedAiApiFormat,
  parseVendorSources,
  sharedKeyRefForSource,
  vendorSupports,
} from './aiVendorPresets'

const keys = {
  standard: ['ai_source', 'ai_model'],
  lite: ['lite_ai_source', 'lite_ai_model'],
  pro: ['pro_ai_source', 'pro_ai_model'],
} as const
type Tier = keyof typeof keys
interface TierEdit {
  tier: Tier
  source: string
  model: string
}
export interface TierReview {
  rows: TierEdit[]
  choices: { slug: string; label: string; kind: string; preset?: string }[]
}

function snapshot(fields: ConfigField[]) {
  const values = new Map(fields.map(({ key, value }) => [key, value]))
  const get = (key: string) => values.get(key) ?? ''
  const sources = parseVendorSources(get('ai_vendor_sources'))
  const shared = (ref: string) => Boolean(get(`provider_${ref}_api_key`).trim())
  const builtins = ['openrouter', 'openai', 'gemini']
  const seen = new Set<string>()
  const choices: TierReview['choices'] = sources
    .filter((source) => {
      // Runtime lookup stops at the first row, even if that row is disabled.
      if (seen.has(source.slug)) return false
      seen.add(source.slug)
      const kind = source.kind.trim().toLowerCase()
      const preset = source.preset?.trim().toLowerCase()
      const format = apiFormatForSource(source)
      if (
        !source.enabled ||
        !source.slug ||
        source.slug !== source.slug.trim() ||
        isAgoraSource(source) ||
        kind === 'tencent' ||
        preset === 'agora' ||
        preset === 'mneme' ||
        preset === 'tencent' ||
        /^(mneme|tencent)(-\d+)?$/i.test(source.slug) ||
        !isSupportedAiApiFormat(format) ||
        !vendorSupports({ ...source, kind, api_format: format }, 'text')
      ) {
        return false
      }
      if (!builtins.includes(kind) && !source.base_url?.trim()) return false
      switch (credentialModeForSource(source)) {
        case 'none':
          return true
        case 'own':
          return Boolean(source.api_key?.trim())
        case 'shared': {
          const ref = sharedKeyRefForSource(source)
          return ref !== null && shared(ref)
        }
        default:
          return false
      }
    })
    .map(({ slug, display_name, kind, preset }) => ({
      slug,
      label: display_name || slug,
      kind,
      preset,
    }))
  // A configured row shadows the built-in of the same name, even when disabled.
  const fallback = sources.length ? builtins : [...builtins, 'volcengine']
  for (const slug of fallback) {
    if (!seen.has(slug) && shared(slug))
      choices.push({ slug, label: slug, kind: slug })
  }
  const standard = get('ai_source').trim() || 'openrouter'
  const tiers = (['standard', 'lite', 'pro'] as const).map((tier) => {
    const [sourceKey, modelKey] = keys[tier]
    const model = get(modelKey)
    const source = get(sourceKey).trim() || standard
    const active =
      tier === 'standard' ||
      (!!model.trim() && (tier === 'lite' || get('pro_enabled') === 'true'))
    const ready =
      !!model.trim() && choices.some((option) => option.slug === source)
    return { tier, source, model, active, ready }
  })
  return { choices, tiers }
}

export function reviewTiers(
  saved: ConfigField[],
  draft: ConfigField[],
): TierReview | null {
  const before = snapshot(saved)
  const { tiers, choices } = snapshot(draft)
  // An unchanged historical error must not block saving unrelated settings.
  const rows = tiers
    .filter((row, index) => {
      const old = before.tiers[index]
      return (
        row.active &&
        !row.ready &&
        (!old.active ||
          old.ready ||
          old.source !== row.source ||
          old.model !== row.model)
      )
    })
    .map(({ tier, model, source }) => ({ tier, model, source }))
  return rows.length ? { rows, choices } : null
}

export function applyTierEdits(fields: ConfigField[], edits: TierEdit[]) {
  const changes = new Map<string, string>()
  for (const { tier, source, model } of edits) {
    const [sourceKey, modelKey] = keys[tier]
    changes.set(sourceKey, source)
    changes.set(modelKey, model)
  }
  return fields.map((field) =>
    changes.has(field.key)
      ? { ...field, value: changes.get(field.key)! }
      : field,
  )
}
