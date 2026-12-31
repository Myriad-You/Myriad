import assert from 'node:assert/strict'
import { test } from 'node:test'
import { applyTierEdits, reviewTiers } from './aiTierValidation'

const source = {
  slug: 'local',
  display_name: 'Local',
  enabled: true,
  kind: 'openai_compatible',
  base_url: 'https://example.test/v1',
  credential_mode: 'own',
  api_key: 'masked',
}
function fields(overrides: Record<string, string> = {}) {
  return Object.entries({
    ai_source: 'local',
    ai_model: 'custom',
    lite_ai_source: '',
    lite_ai_model: 'quick',
    pro_enabled: 'true',
    pro_ai_source: '',
    pro_ai_model: 'large',
    ai_vendor_sources: JSON.stringify([source]),
    ...overrides,
  }).map(([key, value]) => ({
    key,
    value,
    label: key,
    field_type: 'text',
    placeholder: '',
    required: false,
  }))
}
const saved = fields()
test('accepts inherited tiers and custom names; ignores disabled or empty tiers', () => {
  assert.equal(reviewTiers(saved, fields({ ai_model: 'my/local' })), null)
  assert.equal(
    reviewTiers(
      saved,
      fields({
        lite_ai_model: ' ',
        lite_ai_source: 'gone',
        pro_enabled: 'false',
        pro_ai_source: 'gone',
      }),
    ),
    null,
  )
  assert.equal(
    reviewTiers(saved, fields({ pro_ai_model: '', pro_ai_source: 'gone' })),
    null,
  )
})
test('reports only a broken selection, not an unrelated edit on a legacy install', () => {
  const broken = fields({ lite_ai_source: 'openrouter' })
  assert.deepEqual(
    reviewTiers(saved, broken)?.rows.map((row) => row.tier),
    ['lite'],
  )
  assert.equal(
    reviewTiers(
      broken,
      fields({ lite_ai_source: 'openrouter', ai_image_source: 'other' }),
    ),
    null,
  )
  assert.equal(
    reviewTiers(
      broken,
      fields({ lite_ai_source: 'openrouter', lite_ai_model: 'changed' }),
    )?.rows.length,
    1,
  )
})
test('checks ownership, shared references and keyless endpoints without key prefixes', () => {
  for (const patch of [
    { enabled: false },
    { api_key: '  ' },
    { credential_mode: 'shared', shared_key_ref: 'openai' },
    { preset: 'mneme' },
  ]) {
    const draft = fields({
      ai_vendor_sources: JSON.stringify([{ ...source, ...patch }]),
    })
    assert.deepEqual(reviewTiers(saved, draft)?.choices, [])
  }
  for (const patch of [
    { credential_mode: 'none' },
    { credential_mode: 'shared', shared_key_ref: 'openai' },
  ]) {
    assert.equal(
      reviewTiers(
        saved,
        fields({
          ai_vendor_sources: JSON.stringify([
            { ...source, ...patch, api_key: '' },
          ]),
          provider_openai_api_key: 'masked',
        }),
      ),
      null,
    )
  }
})
test('batch repairs preserve individual models, untouched fields and the original draft', () => {
  const draft = fields({
    ai_source: 'missing',
    lite_ai_source: 'missing',
    pro_enabled: 'false',
  })
  const before = structuredClone(draft)
  const review = reviewTiers(saved, draft)!
  const edits = review.rows.map((row) => ({ ...row, source: 'local' }))
  edits[1].model = 'new-name'
  assert.deepEqual(draft, before)
  const next = applyTierEdits(draft, edits)
  assert.deepEqual(
    next,
    fields({
      lite_ai_source: 'local',
      lite_ai_model: 'new-name',
      pro_enabled: 'false',
    }),
  )
  assert.equal(reviewTiers(saved, next), null)
  assert.deepEqual(draft, before)
})

test('adding a provider and editing the model must not leave the unusable default selected', () => {
  const initial = fields({
    ai_vendor_sources: '[]',
    ai_source: 'openrouter',
    lite_ai_model: '',
    pro_enabled: 'false',
  })
  const draft = fields({
    ai_source: 'openrouter',
    ai_model: 'deepseek-flash',
    lite_ai_model: '',
    pro_enabled: 'false',
    ai_vendor_sources: JSON.stringify([
      {
        ...source,
        slug: 'deepseek',
        display_name: 'DeepSeek',
        api_key: '••••••••',
      },
    ]),
  })
  const review = reviewTiers(initial, draft)!
  assert.deepEqual(review.choices, [
    {
      slug: 'deepseek',
      label: 'DeepSeek',
      kind: source.kind,
      preset: undefined,
    },
  ])
  assert.deepEqual(review.rows, [
    { tier: 'standard', source: 'openrouter', model: 'deepseek-flash' },
  ])
  const confirmed = applyTierEdits(draft, [
    { ...review.rows[0], source: 'deepseek' },
  ])
  assert.equal(reviewTiers(initial, confirmed), null)
  assert.equal(reviewTiers(confirmed, structuredClone(confirmed)), null)
})

test('a disabled row overrides a shared built-in credential', () => {
  const draft = fields({
    ai_source: 'openai',
    provider_openai_api_key: '••••••••',
    ai_vendor_sources: JSON.stringify([
      { ...source, slug: 'openai', enabled: false },
    ]),
  })
  assert.deepEqual(reviewTiers(saved, draft)?.choices, [])
})

function reviewSources(sources: object[], extra: Record<string, string> = {}) {
  return reviewTiers(
    saved,
    fields({
      ai_vendor_sources: JSON.stringify(sources),
      ai_model: 'new-model',
      ...extra,
    }),
  )
}

test('legacy text gateways default to the runtime format without a preset', () => {
  for (const kind of ['custom', 'anthropic']) {
    assert.equal(
      reviewSources([{ ...source, kind, slug: 'legacy-gw' }], {
        ai_source: 'legacy-gw',
      }),
      null,
    )
  }
  assert.equal(
    reviewSources([{ ...source, kind: ' OpenAI ', base_url: '' }]),
    null,
  )
})
test('a protocol alone never turns speech or embedding sources into chat', () => {
  for (const patch of [
    { kind: 'agora' },
    { kind: ' Tencent ' },
    { preset: ' MNEME ' },
    { slug: 'mneme-2' },
    { slug: 'tencent-2' },
  ]) {
    assert.deepEqual(
      reviewSources([{ ...source, api_format: 'openai', ...patch }])?.choices,
      [],
      JSON.stringify(patch),
    )
  }
  assert.equal(
    reviewSources([{ ...source, slug: 'hunyuan', preset: 'tencentHunyuan' }], {
      ai_source: 'hunyuan',
    }),
    null,
  )
})
test('a duplicate slug always resolves to the first row', () => {
  assert.deepEqual(
    reviewSources([{ ...source, enabled: false }, source])?.choices,
    [],
  )
  assert.deepEqual(
    reviewSources([source, source], { ai_source: 'unknown' })?.choices,
    [{ slug: 'local', label: 'Local', kind: source.kind, preset: undefined }],
  )
})
test('Volcengine is synthesized only for an empty list with a shared key', () => {
  const shared = {
    provider_volcengine_api_key: '••••••••',
    ai_source: 'volcengine',
  }
  assert.equal(reviewSources([], shared), null)
  assert.deepEqual(reviewSources([source], shared)?.choices, [
    { slug: 'local', label: 'Local', kind: source.kind, preset: undefined },
  ])
  assert.deepEqual(reviewSources([], { ai_source: 'volcengine' })?.choices, [])
})

test('adding a standby provider does not force a change to an untouched tier', () => {
  const before = fields({ ai_source: 'openrouter', ai_vendor_sources: '[]' })
  const after = fields({ ai_source: 'openrouter' })
  assert.equal(reviewTiers(before, after), null)
  assert.deepEqual(
    after.find((field) => field.key === 'ai_source')?.value,
    'openrouter',
  )
})
