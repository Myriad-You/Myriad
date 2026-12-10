// Saving a figure's edit record and moving between its versions: the worn bust, or a full-body set.

import type { MeropeRigManifest } from '@myriad/figure/rig'
import type { EditRecord } from './edits'
import { isRigManifest } from '@myriad/figure/rig'
import { currentCopy } from '../../../../i18n/localeCopy'
import { apiService } from '../../../../services/api'
import { fullBodyPath, meropeError, PREFIX, RIG_MUTATION_TIMEOUT_MS } from '../../api'

/** Which figure: the worn bust, or the full-body set with this id. */
export type FigureSlot = { kind: 'bust' } | { kind: 'fullBody', outfitId: string }

export type Outcome = { status: 'done' } | { status: 'skipped', reason: string }

export interface SavedFigure {
  manifest: MeropeRigManifest
  assetId: string
}

export interface FigureVersion {
  assetId: string
  /** When the package was made, ISO 8601. */
  madeAt: string
  /** Steps of the edit record that made it; 0 for a figure as it was built. */
  editSteps: number
}

const PACKAGE_ID = /^[0-9a-f]{64}$/u

function slotPath(slot: FigureSlot): string {
  return `${PREFIX}${slot.kind === 'bust' ? '' : fullBodyPath(slot.outfitId)}`
}

function readSaved(data: { manifest?: unknown, assetId?: unknown }, fallback: string): SavedFigure {
  if (!isRigManifest(data.manifest) || typeof data.assetId !== 'string' || !PACKAGE_ID.test(data.assetId)) {
    throw new Error(fallback)
  }
  return { manifest: data.manifest, assetId: data.assetId }
}

function isOutcome(value: unknown): value is Outcome {
  const outcome = value as Partial<{ status: unknown, reason: unknown }> | null
  return typeof outcome === 'object' && outcome !== null
    && (outcome.status === 'done' || (outcome.status === 'skipped' && typeof outcome.reason === 'string'))
}

/** The whole record applied to the figure's base, saved as a new package that takes its place. */
export async function saveFigureEdits(slot: FigureSlot, assetId: string, record: EditRecord): Promise<SavedFigure & { outcomes: Outcome[] }> {
  const failed = currentCopy().merope.pieces.saveFailed
  try {
    const data = await apiService.patch<{ manifest?: unknown, assetId?: unknown, outcomes?: unknown }>(
      `${slotPath(slot)}/edits`,
      { assetId, record },
      { timeout: RIG_MUTATION_TIMEOUT_MS },
    )
    const outcomes = Array.isArray(data.outcomes) ? data.outcomes.filter(isOutcome) : []
    return { ...readSaved(data, failed), outcomes }
  } catch (reason) {
    throw meropeError(reason, failed)
  }
}

/** The figure's recent packages, newest first, and the one it plays. */
export async function listFigureVersions(slot: FigureSlot): Promise<{ current: string | null, versions: FigureVersion[] }> {
  try {
    const data = await apiService.get<{ current?: unknown, versions?: unknown }>(`${slotPath(slot)}/versions`)
    const versions = (Array.isArray(data.versions) ? data.versions : []).filter((value): value is FigureVersion => {
      const version = value as Partial<FigureVersion> | null
      return typeof version === 'object' && version !== null && typeof version.assetId === 'string'
        && PACKAGE_ID.test(version.assetId) && typeof version.madeAt === 'string' && typeof version.editSteps === 'number'
    })
    return { current: typeof data.current === 'string' ? data.current : null, versions }
  } catch (reason) {
    throw meropeError(reason, currentCopy().merope.pieces.versionsFailed)
  }
}

/** Puts `version` in the place of `assetId`, the package the figure plays now. */
export async function switchFigureVersion(slot: FigureSlot, assetId: string, version: string): Promise<SavedFigure> {
  const failed = currentCopy().merope.pieces.versionFailed
  try {
    const data = await apiService.post<{ manifest?: unknown, assetId?: unknown }>(
      `${slotPath(slot)}/versions/use`,
      { assetId, version },
    )
    return readSaved(data, failed)
  } catch (reason) {
    throw meropeError(reason, failed)
  }
}

/**
 * Package `assetId` of one of the owner's figures (a version, or the base an edited one was made
 * on); null when the site does not have it.
 */
export async function loadPackageManifest(assetId: string): Promise<MeropeRigManifest | null> {
  try {
    const data = await apiService.get<unknown>(`${PREFIX}/studio/packages/${assetId}/manifest`)
    if (!isRigManifest(data)) throw new Error(currentCopy().merope.pieces.loadFailed)
    return data
  } catch (reason) {
    const error = meropeError(reason, currentCopy().merope.pieces.loadFailed)
    if (error.status === 404) return null
    throw error
  }
}
