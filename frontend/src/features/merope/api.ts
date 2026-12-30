import type { MeropeRigManifest } from '@myriad/figure/rig'
import type { OutfitFigure } from './persona/wardrobe'
import type { StoredPoseCorrections } from './workbench/poseCorrectionPackage'
import { isLiveMeropeManifest, isRigManifest } from '@myriad/figure/rig'
import { currentCopy } from '../../i18n/localeCopy'
import { ApiError, apiService } from '../../services/api'

export const PREFIX = '/merope/rig'
/** A floor only: under /api/merope/ the wait is AI_IMAGE_REQUEST_TIMEOUT_MS. */
export const RIG_MUTATION_TIMEOUT_MS = 6 * 60 * 1000
/** Keep in sync with MEROPE_PROXY_TIMEOUT_MS and get_long_running_client. */
const PORTRAIT_GENERATION_TIMEOUT_MS = 15 * 60 * 1000

export class MeropeApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly code?: string,
  ) {
    super(message)
    this.name = 'MeropeApiError'
  }
}

export interface SiteFace {
  manifest: MeropeRigManifest | null
  portraitUrl: string | null
  generationFingerprint: string | null
  assetId: string | null
}

function payloadCode(payload: Record<string, unknown>): string | undefined {
  return typeof payload.code === 'string' && payload.code.trim()
    ? payload.code
    : undefined
}

function readPortraitUrl(data: { portraitUrl?: unknown }): string | null {
  return typeof data.portraitUrl === 'string' && data.portraitUrl.trim()
    ? data.portraitUrl
    : null
}

/** What a redraw square to the camera would put right in an uploaded picture. */
export type UprightReason = 'turned' | 'backdrop' | 'held' | 'arms'
const UPRIGHT_REASONS: readonly unknown[] = ['turned', 'backdrop', 'held', 'arms']

/** An upload is looked at before it is stored; this is what of it the rig cannot take. */
function readUprightReasons(data: { uprightReasons?: unknown }): UprightReason[] {
  return Array.isArray(data.uprightReasons)
    ? data.uprightReasons.filter((reason): reason is UprightReason => UPRIGHT_REASONS.includes(reason))
    : []
}

export function meropeError(
  reason: unknown,
  fallback: string,
  status = 500,
): MeropeApiError {
  const failure = reason instanceof ApiError && reason.status > 0 ? reason : null
  const resolvedStatus = failure ? failure.status : status
  const payload =
    failure?.body && typeof failure.body === 'object'
      ? (failure.body as Record<string, unknown>)
      : {}
  return new MeropeApiError(
    typeof payload.error === 'string'
      ? payload.error
      : typeof payload.message === 'string'
        ? payload.message
        : reason instanceof Error
          ? reason.message
          : fallback,
    resolvedStatus,
    payloadCode(payload),
  )
}

let siteFaceInflight: Promise<SiteFace> | null = null

export async function getSiteFace(): Promise<SiteFace> {
  if (siteFaceInflight) return siteFaceInflight
  siteFaceInflight = loadFace(`${PREFIX}/active`).finally(() => {
    siteFaceInflight = null
  })
  return siteFaceInflight
}

export function fullBodyPath(outfitId: string): string {
  return `/full-body/${encodeURIComponent(outfitId)}`
}

/** A full-body set's picture and package, for the owner's workbench. */
export async function getFullBodyFace(outfitId: string): Promise<SiteFace> {
  return loadFace(`${PREFIX}${fullBodyPath(outfitId)}`)
}

async function loadFace(path: string): Promise<SiteFace> {
  try {
    const data = await apiService.get<{
      manifest?: unknown
      portraitUrl?: unknown
      generationFingerprint?: unknown
      assetId?: unknown
    }>(path)
    return readFaceResponse(data)
  } catch (reason) {
    const error = meropeError(reason, currentCopy().merope.loadFailed)
    if (error.status === 404) return readFaceResponse({})
    throw error
  }
}

export async function getWardrobeFace(outfitId: string): Promise<SiteFace> {
  const id = outfitId.trim()
  if (!id) {
    return {
      manifest: null,
      portraitUrl: null,
      generationFingerprint: null,
      assetId: null,
    }
  }
  return loadFace(`/agent/wardrobe/${encodeURIComponent(id)}/face`)
}

function readFaceResponse(
  data: {
    manifest?: unknown
    portraitUrl?: unknown
    generationFingerprint?: unknown
    assetId?: unknown
  },
): SiteFace {
  const manifest = isLiveMeropeManifest(data.manifest) ? data.manifest : null
  return {
    manifest,
    portraitUrl: readPortraitUrl(data),
    generationFingerprint:
      typeof data.generationFingerprint === 'string' &&
      /^[0-9a-f]{64}$/iu.test(data.generationFingerprint)
        ? data.generationFingerprint.toLowerCase()
        : null,
    assetId: typeof data.assetId === 'string' ? data.assetId : null,
  }
}

export async function saveRigPoseCorrections(assetId: string, corrections: StoredPoseCorrections): Promise<{ manifest: MeropeRigManifest; assetId: string }> {
  try {
    const data = await apiService.patch<{ manifest: unknown; assetId: unknown }>(`${PREFIX}/pose-corrections`, { assetId, corrections })
    if (!isRigManifest(data.manifest) || typeof data.assetId !== 'string' || !/^[0-9a-f]{64}$/u.test(data.assetId)) {
      throw new Error(currentCopy().merope.poseCorrection.failed)
    }
    return { manifest: data.manifest, assetId: data.assetId }
  } catch (reason) {
    const error = meropeError(reason, currentCopy().merope.poseCorrection.failed)
    if (error.status === 409) throw new Error(currentCopy().merope.poseCorrection.conflict)
    throw error
  }
}

/** A full-body set's corrections, saved into a new package for that set. */
export async function saveFullBodyPoseCorrections(outfitId: string, assetId: string, corrections: StoredPoseCorrections): Promise<{ manifest: MeropeRigManifest; assetId: string }> {
  try {
    const data = await apiService.patch<{ manifest: unknown; assetId: unknown }>(`${PREFIX}${fullBodyPath(outfitId)}/pose-corrections`, { assetId, corrections })
    if (!isRigManifest(data.manifest) || typeof data.assetId !== 'string' || !/^[0-9a-f]{64}$/u.test(data.assetId)) {
      throw new Error(currentCopy().merope.poseCorrection.failed)
    }
    return { manifest: data.manifest, assetId: data.assetId }
  } catch (reason) {
    const error = meropeError(reason, currentCopy().merope.poseCorrection.failed)
    if (error.status === 409) throw new Error(currentCopy().merope.poseCorrection.conflict)
    throw error
  }
}

/** A full-body set's stance, saved into its rig as a new package (figureFloat). */
export async function saveFullBodyStance(outfitId: string, assetId: string, stance: 'ground' | 'float'): Promise<{ manifest: MeropeRigManifest; assetId: string }> {
  try {
    const data = await apiService.patch<{ manifest: unknown; assetId: unknown }>(`${PREFIX}${fullBodyPath(outfitId)}/stance`, { assetId, stance })
    if (!isRigManifest(data.manifest) || typeof data.assetId !== 'string' || !/^[0-9a-f]{64}$/u.test(data.assetId)) {
      throw new Error(currentCopy().merope.fullBody.stanceFailed)
    }
    return { manifest: data.manifest, assetId: data.assetId }
  } catch (reason) {
    throw meropeError(reason, currentCopy().merope.fullBody.stanceFailed)
  }
}

export async function uploadSitePortrait(image: Blob): Promise<{
  portraitUrl: string
  uprightReasons: UprightReason[]
}> {
  const body = new FormData()
  body.append(
    'image',
    image,
    image instanceof File ? image.name : 'uploaded-portrait.png',
  )
  try {
    const data = await apiService.post<{ portraitUrl?: unknown; uprightReasons?: unknown }>(
      `${PREFIX}/portrait/upload`,
      body,
      {
        timeout: RIG_MUTATION_TIMEOUT_MS,
      },
    )
    const portraitUrl = readPortraitUrl(data)
    if (!portraitUrl) {
      throw new MeropeApiError(currentCopy().merope.portraitUploadFailed, 502)
    }
    return { portraitUrl, uprightReasons: readUprightReasons(data) }
  } catch (reason) {
    if (reason instanceof MeropeApiError) throw reason
    throw meropeError(reason, currentCopy().merope.portraitUploadFailed)
  }
}

/** The owner's own picture for a bust set that is not worn. */
export async function uploadOutfitPortrait(
  outfitId: string,
  image: Blob,
): Promise<{
  portraitUrl: string
  uprightReasons: UprightReason[]
}> {
  const body = new FormData()
  body.append(
    'image',
    image,
    image instanceof File ? image.name : 'uploaded-portrait.png',
  )
  try {
    const data = await apiService.post<{ portraitUrl?: unknown; uprightReasons?: unknown }>(
      `${PREFIX}/outfits/${encodeURIComponent(outfitId)}/portrait/upload`,
      body,
      { timeout: RIG_MUTATION_TIMEOUT_MS },
    )
    const portraitUrl = readPortraitUrl(data)
    if (!portraitUrl) {
      throw new MeropeApiError(currentCopy().merope.portraitUploadFailed, 502)
    }
    return { portraitUrl, uprightReasons: readUprightReasons(data) }
  } catch (reason) {
    if (reason instanceof MeropeApiError) throw reason
    throw meropeError(reason, currentCopy().merope.portraitUploadFailed)
  }
}

/** A finished figure (`.chara`) for an empty set, with the figure at rest as the set's picture. */
export async function uploadOutfitChara(outfitId: string, figure: { file: Blob, picture: Blob }): Promise<OutfitFigure> {
  const body = new FormData()
  body.append('package', figure.file, 'figure.chara')
  body.append('image', figure.picture, 'figure.png')
  try {
    const { portraitUrl, assetId } = await apiService.post<{ portraitUrl: string, assetId: string }>(`${PREFIX}/outfits/${encodeURIComponent(outfitId)}/chara`, body, { timeout: RIG_MUTATION_TIMEOUT_MS })
    return { portraitAssetId: portraitUrl, rigAssetId: assetId }
  } catch (reason) {
    throw meropeError(reason, currentCopy().merope.charaFailed)
  }
}

/** The owner's own picture for a full-body set. */
export async function uploadFullBodyPortrait(
  outfitId: string,
  image: Blob,
): Promise<{
  portraitUrl: string
  uprightReasons: UprightReason[]
}> {
  const body = new FormData()
  body.append(
    'image',
    image,
    image instanceof File ? image.name : 'uploaded-full-body.png',
  )
  try {
    const data = await apiService.post<{ portraitUrl?: unknown; uprightReasons?: unknown }>(
      `${PREFIX}${fullBodyPath(outfitId)}/portrait/upload`,
      body,
      { timeout: RIG_MUTATION_TIMEOUT_MS },
    )
    const portraitUrl = readPortraitUrl(data)
    if (!portraitUrl) {
      throw new MeropeApiError(currentCopy().merope.portraitUploadFailed, 502)
    }
    return { portraitUrl, uprightReasons: readUprightReasons(data) }
  } catch (reason) {
    if (reason instanceof MeropeApiError) throw reason
    throw meropeError(reason, currentCopy().merope.portraitUploadFailed)
  }
}

export async function generateStickerAvatar(): Promise<{
  avatarUrl: string | null
}> {
  try {
    const data = await apiService.post<{ avatarUrl?: unknown }>(
      `${PREFIX}/avatar`,
      {},
      { timeout: PORTRAIT_GENERATION_TIMEOUT_MS },
    )
    return {
      avatarUrl:
        typeof data.avatarUrl === 'string' &&
        data.avatarUrl.trim()
          ? data.avatarUrl
          : null,
    }
  } catch (reason) {
    if (reason instanceof MeropeApiError) throw reason
    throw meropeError(reason, currentCopy().merope.avatarFailed)
  }
}

/**
 * Draws a full-body set's picture: redrawn from the bust set it was made
 * from, or from its design.
 */
export async function generateFullBodyPortrait(outfitId: string): Promise<{
  portraitUrl: string | null
  generationFingerprint: string | null
}> {
  try {
    const data = await apiService.post<{
      portraitUrl?: unknown
      generationFingerprint?: unknown
    }>(`${PREFIX}${fullBodyPath(outfitId)}/portrait`, {}, {
      timeout: PORTRAIT_GENERATION_TIMEOUT_MS,
    })
    return {
      portraitUrl: readPortraitUrl(data),
      generationFingerprint:
        typeof data.generationFingerprint === 'string' &&
        /^[0-9a-f]{64}$/iu.test(data.generationFingerprint)
          ? data.generationFingerprint.toLowerCase()
          : null,
    }
  } catch (reason) {
    if (reason instanceof MeropeApiError) throw reason
    throw meropeError(reason, currentCopy().merope.fullBody.failed)
  }
}

/** Whether the server is drawing this full-body set's picture now (begun before a reload, or in another tab). */
export async function fullBodyPortraitDrawing(outfitId: string): Promise<boolean> {
  const data = await apiService.get<{ drawing?: unknown }>(`${PREFIX}${fullBodyPath(outfitId)}/portrait`)
  return data.drawing === true
}

export async function generateSitePortrait(
  prompt?: string,
  options?: { edit?: boolean },
): Promise<{
  portraitUrl: string | null
  generationFingerprint: string | null
}> {
  try {
    const data = await apiService.post<{
      portraitUrl?: unknown
      generationFingerprint?: unknown
    }>(
      `${PREFIX}/portrait`,
      { prompt, edit: options?.edit === true },
      { timeout: PORTRAIT_GENERATION_TIMEOUT_MS },
    )
    const fingerprint =
      typeof data.generationFingerprint === 'string' &&
      /^[0-9a-f]{64}$/iu.test(data.generationFingerprint)
        ? data.generationFingerprint.toLowerCase()
        : null
    return {
      portraitUrl: readPortraitUrl(data),
      generationFingerprint: fingerprint,
    }
  } catch (reason) {
    if (reason instanceof MeropeApiError) throw reason
    throw meropeError(reason, currentCopy().merope.visualFailed)
  }
}
