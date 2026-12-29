// The accessories panel's state: the package edits are made on, its pieces, the draft against
// the record saved, saving it, and the figure's versions.

import type { MeropeRigManifest } from '@myriad/figure/rig'
import type { Change, Draft, EditRecord, PieceRow, Playback } from './edits'
import type { FigureSlot, FigureVersion, Outcome, SavedFigure } from './piecesApi'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useI18n } from '../../../../contexts/I18nContext'
import { userFacingError } from '../../../../utils/userFacingError'
import { armLayers, draftFrom, hairLayers, isBaseOf, named, pieceRows, recordFrom, rowOfLayer, sameDraft, withChange } from './edits'
import { rowName } from './pieceNames'
import { listFigureVersions, loadPackageManifest, saveFigureEdits, switchFigureVersion } from './piecesApi'

interface Options {
  slot: FigureSlot
  /** The package the figure plays now, and its id. */
  manifest: MeropeRigManifest
  assetId: string
  /** A new package now plays: the page loads it again. */
  onChanged: (saved: SavedFigure) => Promise<void>
}

/** The package edits are made on: loading, there, or not on this site for this figure (edited elsewhere). */
type Base = { state: 'loading' } | { state: 'missing' } | { state: 'failed', message: string } | { state: 'ready', id: string, manifest: MeropeRigManifest }

const EMPTY: Draft = { changes: {}, unmatched: [] }

function playbackOf(manifest: MeropeRigManifest): Playback | null {
  const playback = manifest.anime25dPlayback as Playback | undefined
  return playback && Array.isArray(playback.layers) ? playback : null
}

export function usePieceEditing({ slot, manifest, assetId, onChanged }: Options) {
  const { t } = useI18n()
  const words = t.merope.pieces
  const shown = playbackOf(manifest)
  const edited = shown !== null && (shown.editRecord !== undefined || shown.editBase !== undefined)
  const baseId = edited ? (shown?.editBase ?? null) : assetId

  const [base, setBase] = useState<Base>({ state: 'loading' })
  useEffect(() => {
    if (!edited) {
      setBase({ state: 'ready', id: assetId, manifest })
      return
    }
    if (!baseId) {
      setBase({ state: 'missing' })
      return
    }
    let cancelled = false
    setBase({ state: 'loading' })
    loadPackageManifest(baseId).then(
      (found) => {
        if (!cancelled) setBase(found && isBaseOf(found, manifest) ? { state: 'ready', id: baseId, manifest: found } : { state: 'missing' })
      },
      (reason) => {
        if (!cancelled) setBase({ state: 'failed', message: userFacingError(reason, words.loadFailed) })
      },
    )
    return () => {
      cancelled = true
    }
  }, [assetId, baseId, edited, manifest, words.loadFailed])

  const basePlayback = base.state === 'ready' ? playbackOf(base.manifest) : null
  const rows = useMemo<PieceRow[]>(() => (basePlayback ? pieceRows(basePlayback) : []), [basePlayback])
  const arms = useMemo(() => (basePlayback ? armLayers(basePlayback) : []), [basePlayback])
  const hair = useMemo(() => (basePlayback ? hairLayers(basePlayback) : []), [basePlayback])
  const savedRecord = shown?.editRecord
  const saved = useMemo(() => draftFrom(savedRecord, rows, arms, hair), [savedRecord, rows, arms, hair])
  const [draft, setDraft] = useState<Draft>(EMPTY)
  const shownRows = useMemo(() => named(rows, draft.changes), [rows, draft.changes])
  // Each package opened, and each base read, starts from the record it was saved with.
  useEffect(() => setDraft(saved), [saved])

  const sourceMasterAssetId = base.state === 'ready' ? base.manifest.sourceMasterAssetId : undefined
  const record: EditRecord | null = typeof sourceMasterAssetId === 'string' ? recordFrom(draft, rows, sourceMasterAssetId) : null
  const dirty = record !== null && !sameDraft(saved, draft, rows)

  const [busy, setBusy] = useState(false)
  const [notes, setNotes] = useState<string[]>([])
  const [error, setError] = useState<string | null>(null)

  const [versions, setVersions] = useState<FigureVersion[] | null>(null)
  const slotKey = slot.kind === 'bust' ? 'bust' : `full:${slot.outfitId}`
  const scopeRef = useRef({ slotKey, mounted: true, inFlight: false })
  scopeRef.current.slotKey = slotKey
  useEffect(() => () => {
    scopeRef.current.mounted = false
  }, [])
  useEffect(() => {
    let cancelled = false
    listFigureVersions(slot).then(
      (listed) => {
        if (!cancelled) setVersions(listed.versions)
      },
      () => {
        if (!cancelled) setVersions(null)
      },
    )
    return () => {
      cancelled = true
    }
  // The slot by value (slotKey): a new object for the same figure lists nothing new.
  }, [slotKey, assetId])

  const run = useCallback(async (work: () => Promise<string[]>, fallback: string) => {
    if (scopeRef.current.inFlight) return
    const startedSlot = scopeRef.current.slotKey
    const sameSlot = () => scopeRef.current.mounted && scopeRef.current.slotKey === startedSlot
    scopeRef.current.inFlight = true
    setBusy(true)
    setError(null)
    setNotes([])
    try {
      const outcome = await work()
      if (sameSlot()) setNotes(outcome)
    } catch (reason) {
      if (sameSlot()) setError(userFacingError(reason, fallback))
    } finally {
      scopeRef.current.inFlight = false
      if (scopeRef.current.mounted) setBusy(false)
    }
  }, [])

  // Each once: a garment's sleeve is in several pictures of her arm.
  const skips = (outcomes: Outcome[], steps: EditRecord['steps']) => [...new Set(outcomes.flatMap((outcome, index) => {
    if (outcome.status !== 'skipped') return []
    const step = steps[index]
    const target = step?.target ?? ''
    const ofLayer = step?.op === 'replace' || step?.op === 'chain' ? rowOfLayer(shownRows, target) : undefined
    const row = ofLayer ?? shownRows.find(row => row.target === target)
    let name = row ? rowName(row, words) : target
    let { reason } = outcome
    if (step?.op === 'hold') name = words.hand
    if (step?.op === 'arm') name = words.arm
    if (step?.op === 'strands') name = words.hair
    if (step?.op === 'anchor') name = words.point
    if (step?.op === 'turn') name = words.turn
    // The words for this one are about places in front and behind.
    if (reason === 'out-of-range' && !['order', 'add', 'assign'].includes(step?.op ?? '')) reason = 'too-far'
    if (step?.op === 'replace' && arms.includes(target)) name = words.arm
    if (step?.op === 'region') {
      name = words.sleeve.replace('{name}', name)
      // The arm's picture it is in, which the words for this reason would call a piece to go in front of.
      if (reason === 'reference-missing') reason = 'target-missing'
    }
    return [words.skipped.replace('{name}', name).replace('{reason}', (words.reasons as Record<string, string>)[reason] ?? words.reasons.other)]
  }))]

  const save = () => run(async () => {
    if (!record) return []
    const result = await saveFigureEdits(slot, assetId, record)
    await onChanged(result)
    const skipped = skips(result.outcomes, record.steps)
    return skipped.length > 0 ? skipped : [words.saved]
  }, words.saveFailed)

  const takeVersion = (version: string) => run(async () => {
    await onChanged(await switchFigureVersion(slot, assetId, version))
    return []
  }, words.versionFailed)

  return {
    base,
    /** The pieces, under the names the draft gives them. */
    rows: shownRows,
    draft,
    dirty,
    busy,
    notes,
    error,
    versions,
    /** What is on the still: the saved package, or the base with the draft on it. */
    showing: dirty ? 'draft' as const : 'saved' as const,
    change: (target: string, next: Change | undefined) => setDraft(current => withChange(current, target, next)),
    clearUnmatched: () => setDraft(current => ({ ...current, unmatched: [] })),
    discard: () => setDraft(saved),
    save,
    takeVersion,
  }
}

export type PieceEditing = ReturnType<typeof usePieceEditing>
