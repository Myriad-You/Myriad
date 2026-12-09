import type { MeropeRigManifest } from '@myriad/figure/rig'
import type { FigureSlot, SavedFigure } from './piecesApi'
import type { StillPreview } from './still'
import { useMemo, useState } from 'react'
import { SettingGroup, SettingsButton, SettingTitleTag } from '../../../../components/settings'
import { useI18n } from '../../../../contexts/I18nContext'
import { siteMediaUrl } from '../../../../utils/siteMediaUrl'
import { previewFrom, rowOfLayer } from './edits'
import { PieceEditor } from './PieceEditor'
import { bodyReferences, hostOf, rowName } from './pieceNames'
import { PieceStill } from './PieceStill'
import { PieceVersions } from './PieceVersions'
import { stillOf } from './still'
import { usePieceEditing } from './usePieceEditing'
import './pieces.css'

interface Props {
  slot: FigureSlot
  /** The package the figure plays now, and its id. */
  manifest: MeropeRigManifest
  assetId: string
  /** A new package plays now (saved, or another version put back): load the figure again. */
  onChanged: (saved: SavedFigure) => Promise<void>
}

/**
 * 「这套的配件」: the outfit's figure still on the left, its pieces on the right; take one off,
 * recolour it, put it in front or behind, change how it moves, and save the whole record; go
 * back to an earlier version.
 */
export function PiecesPanel({ slot, manifest, assetId, onChanged }: Props) {
  const { t } = useI18n()
  const words = t.merope.pieces
  const editing = usePieceEditing({ slot, manifest, assetId, onChanged })
  const { base, rows, draft, dirty, busy, showing } = editing
  const [selected, setSelected] = useState<string | null>(null)
  const chosen = rows.find(row => row.target === selected) ?? null

  // The saved package as it is, or the base with the draft on it.
  const stillManifest = showing === 'draft' && base.state === 'ready' ? base.manifest : manifest
  const still = useMemo(() => stillOf(stillManifest.anime25dPlayback), [stillManifest])
  const preview = useMemo<StillPreview>(() => {
    const drafted = previewFrom(draft, rows, selected)
    return showing === 'draft' ? drafted : { hidden: [], recolor: [], selected: drafted.selected }
  }, [draft, rows, selected, showing])

  const basePlayback = base.state === 'ready' ? base.manifest.anime25dPlayback : null
  const references = chosen && basePlayback
    ? [
        ...rows.filter(row => row.target !== chosen.target).map(row => ({ target: row.target, name: rowName(row, words) })),
        ...bodyReferences(basePlayback as { layers: { name: string, role?: string }[] })
          .map(name => ({ target: name, name: (words.body as Record<string, string>)[name] ?? name })),
      ]
    : []

  const content = (() => {
    if (base.state === 'loading') return <p className="merope-motion-rig__hint">{words.loading}</p>
    if (base.state === 'failed') return <p className="merope-motion-rig__hint" role="alert">{base.message}</p>
    if (base.state === 'missing') return <p className="merope-motion-rig__hint">{words.editedElsewhere}</p>
    return (
      <div className="merope-pieces">
        <div className="merope-pieces__stage">
          {still
            ? (
                <PieceStill
                  still={still}
                  atlasUrl={siteMediaUrl(stillManifest.textures[0]?.url ?? '')}
                  preview={preview}
                  pickable={layer => rowOfLayer(rows, layer) !== undefined}
                  onPick={layer => setSelected(layer === null ? null : (rowOfLayer(rows, layer)?.target ?? null))}
                  label={words.stillLabel}
                />
              )
            : null}
          <p className="merope-motion-rig__hint">{showing === 'draft' ? words.showingDraft : words.showingSaved}</p>
        </div>
        <div className="merope-pieces__side">
          {rows.length === 0 ? <p className="merope-motion-rig__hint">{words.noPieces}</p> : null}
          <ul className="merope-pieces__list">
            {rows.map((row) => {
              const change = draft.changes[row.target]
              const host = hostOf(row, basePlayback, rows, words)
              return (
                <li key={row.target}>
                  <button
                    type="button"
                    className={`merope-pieces__piece${row.target === selected ? ' is-chosen' : ''}`}
                    aria-pressed={row.target === selected}
                    onClick={() => setSelected(row.target === selected ? null : row.target)}
                  >
                    <span className={`merope-pieces__name${change?.removed ? ' is-gone' : ''}`}>{rowName(row, words)}</span>
                    {host ? <span className="merope-pieces__host">{words.hangsOn.replace('{host}', host)}</span> : null}
                    {change ? <span className="merope-pieces__tag">{change.removed ? words.removedTag : words.changedTag}</span> : null}
                  </button>
                </li>
              )
            })}
          </ul>
          {chosen
            ? (
                <PieceEditor
                  key={chosen.target}
                  row={chosen}
                  name={rowName(chosen, words)}
                  change={draft.changes[chosen.target]}
                  references={references}
                  disabled={busy}
                  onChange={next => editing.change(chosen.target, next)}
                />
              )
            : rows.length > 0 ? <p className="merope-motion-rig__hint">{words.choose}</p> : null}
          {draft.unmatched.length > 0
            ? (
                <p className="merope-motion-rig__hint">
                  {words.unmatched.replace('{n}', String(draft.unmatched.length))}
                  {' '}
                  <SettingsButton type="button" size="sm" disabled={busy} onClick={editing.clearUnmatched}>{words.clearUnmatched}</SettingsButton>
                </p>
              )
            : null}
          <div className="merope-motion-asset__actions">
            <SettingsButton type="button" size="sm" variant="primary" disabled={busy || !dirty} loading={busy && dirty} onClick={() => void editing.save()}>
              {busy && dirty ? words.saving : words.save}
            </SettingsButton>
            <SettingsButton type="button" size="sm" disabled={busy || !dirty} onClick={editing.discard}>
              {words.discard}
            </SettingsButton>
          </div>
          {editing.notes.map(note => <p key={note} className="merope-motion-rig__hint" role="status">{note}</p>)}
          {editing.error ? <p className="merope-motion-rig__hint" role="alert">{editing.error}</p> : null}
        </div>
      </div>
    )
  })()

  return (
    <SettingGroup
      title={words.title}
      titleExtra={dirty ? <SettingTitleTag>{words.unsaved}</SettingTitleTag> : null}
      description={words.description}
      id={slot.kind === 'bust' ? 'merope-pieces-bust' : 'merope-pieces-full-body'}
    >
      {content}
      {editing.versions && editing.versions.length > 0
        ? (
            <PieceVersions
              versions={editing.versions}
              current={assetId}
              busy={busy}
              dirty={dirty}
              onUse={version => void editing.takeVersion(version)}
            />
          )
        : null}
    </SettingGroup>
  )
}
