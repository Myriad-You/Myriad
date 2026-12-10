import type { FigureVersion } from './piecesApi'
import { useMemo, useState } from 'react'
import { SettingsButton, SettingTitleTag } from '../../../../components/settings'
import { useI18n } from '../../../../contexts/I18nContext'

interface Props {
  versions: readonly FigureVersion[]
  /** The package the figure plays now. */
  current: string
  busy: boolean
  /** Unsaved changes are lost by switching. */
  dirty: boolean
  onUse: (version: string) => void
}

/** Shown before "more". */
const FIRST = 4

/** The figure's recent versions, newest first: which one plays, and going back to another. */
export function PieceVersions({ versions, current, busy, dirty, onUse }: Props) {
  const { t, locale } = useI18n()
  const words = t.merope.pieces
  const [open, setOpen] = useState(false)
  const at = versions.findIndex(version => version.assetId === current)
  // One back is the version made before the one playing.
  const previous = at >= 0 ? versions[at + 1] : undefined
  const shown = open ? versions : versions.filter((version, index) => index < FIRST || version.assetId === current)
  const when = useMemo(() => new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeStyle: 'short' }), [locale])
  const confirm = dirty ? words.versionDiscards : undefined
  return (
    <section className="merope-pieces__versions" aria-label={words.versions}>
      <div className="merope-pieces__versions-head">
        <strong>{words.versions}</strong>
        <SettingsButton type="button" size="sm" disabled={busy || !previous} confirm={confirm} onClick={() => previous && onUse(previous.assetId)}>
          {words.stepBack}
        </SettingsButton>
      </div>
      <p className="merope-motion-rig__hint">{words.versionsHint}</p>
      <ul className="merope-pieces__version-list">
        {shown.map(version => (
          <li key={version.assetId} className="merope-pieces__version">
            <span>{when.format(new Date(version.madeAt))}</span>
            <span className="merope-pieces__version-what">
              {version.editSteps > 0 ? words.versionEdited.replace('{n}', String(version.editSteps)) : words.versionPlain}
            </span>
            {version.assetId === current
              ? <SettingTitleTag>{words.versionNow}</SettingTitleTag>
              : (
                  <SettingsButton type="button" size="sm" disabled={busy} confirm={confirm} onClick={() => onUse(version.assetId)}>
                    {words.useVersion}
                  </SettingsButton>
                )}
          </li>
        ))}
      </ul>
      {versions.length > shown.length || open
        ? (
            <SettingsButton type="button" size="sm" onClick={() => setOpen(value => !value)}>
              {open ? words.versionsLess : words.versionsMore.replace('{n}', String(versions.length - shown.length))}
            </SettingsButton>
          )
        : null}
    </section>
  )
}
