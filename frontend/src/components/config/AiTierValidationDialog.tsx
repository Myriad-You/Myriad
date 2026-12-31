import type { TierReview } from './aiTierValidation'
import { useEffect, useRef, useState } from 'react'
import { useConfigI18n } from '../../contexts/I18nContext'
import { InputItem } from '../settings/items/InputItem'
import { ProviderItem } from '../settings/items/ProviderItem'
import { SettingsButton } from '../settings/items/SettingsButton'
import { VendorKindIcon } from './AiVendorSources'

interface Props {
  review: TierReview
  onCancel: () => void
  onConfirm: (rows: TierReview['rows']) => void
}

export function AiTierValidationDialog({ review, onCancel, onConfirm }: Props) {
  const {
    t: { config: t },
    format,
  } = useConfigI18n()
  const ref = useRef<HTMLDialogElement>(null)
  const [rows, setRows] = useState(() =>
    review.rows.map((row) => ({
      ...row,
      source: review.choices.some((c) => c.slug === row.source)
        ? row.source
        : '',
    })),
  )
  useEffect(() => {
    const dialog = ref.current!
    dialog.showModal()
    return () => dialog.close()
  }, [])
  const titles = {
    standard: t.aiStandardModelTitle,
    lite: t.aiLiteModelTitle,
    pro: t.aiProModelTitle,
  }
  const options = review.choices.map(({ slug, label, kind, preset }) => ({
    value: slug,
    label,
    icon: <VendorKindIcon kind={kind} slug={slug} preset={preset} />,
  }))
  const commonSource = rows.every((row) => row.source === rows[0].source)
    ? rows[0]?.source
    : ''
  const available = options.length > 0
  function change(index: number, patch: { source?: string; model?: string }) {
    setRows((current) =>
      current.map((row, i) => (i === index ? { ...row, ...patch } : row)),
    )
  }
  return (
    <dialog
      className="modal-content config-form ai-tier-review"
      ref={ref}
      onCancel={onCancel}
      aria-labelledby="tier-review-title"
    >
      <header className="modal-header">
        <h2 className="modal-title" id="tier-review-title">
          {t.aiTierReview}
        </h2>
      </header>
      <div className="modal-body">
        <p className="info-text">{available ? t.aiTierCheck : t.aiTierNone}</p>
        {available && rows.length > 1 && (
          <ProviderItem
            label={t.aiTierBatch}
            layout="vertical"
            options={options}
            allowDeselect={false}
            value={commonSource}
            onChange={(source) =>
              setRows((current) => current.map((row) => ({ ...row, source })))
            }
          />
        )}
        {rows.map(({ tier, source, model }, index) => (
          <section className="ai-llm-tier" key={tier} aria-label={titles[tier]}>
            <div className="ai-llm-tier-copy">
              <h3 className="ai-llm-tier-title">{titles[tier]}</h3>
              <p className="ai-llm-tier-desc">
                {format(t.aiTierPrevious, {
                  provider: review.rows[index].source,
                })}
              </p>
            </div>
            {available && (
              <>
                <ProviderItem
                  label={t.aiProvider}
                  hint={source ? undefined : t.aiTierSelectHint}
                  layout="vertical"
                  options={options}
                  allowDeselect={false}
                  value={source}
                  onChange={(value) => change(index, { source: value })}
                />
                <InputItem
                  label={t.openaiModelLabel}
                  value={model}
                  onChange={(value) => change(index, { model: value })}
                />
              </>
            )}
          </section>
        ))}
      </div>
      <footer className="modal-footer">
        <SettingsButton onClick={onCancel}>{t.aiTierBack}</SettingsButton>
        {available && (
          <SettingsButton
            variant="primary"
            disabled={rows.some((row) => !row.source || !row.model.trim())}
            onClick={() => onConfirm(rows)}
          >
            {t.aiTierConfirm}
          </SettingsButton>
        )}
      </footer>
    </dialog>
  )
}
