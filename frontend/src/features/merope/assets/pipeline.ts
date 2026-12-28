import type { PreparedRigPsdImport, RigPsdImportOptions } from '@myriad/figure/rig'
import type {
  ImportedRigAsset,
  RigAssetCompileEvent,
  RigAssetPreflight,
} from './compiler'
import type { OwnFaceOptions } from './ownFace'
import { prepareRigPsdImport } from '@myriad/figure/rig'
import { API_URL } from '../../../config'
import {
  fullBodyRigImport,
  getFullBodyFigurePicture,
  getFullBodySkeleton,
  getSiteSkeleton,
  importMeropeRig,
  previewMeropeRigImport,
} from '../api'
import { persistRigAsset, preflightRigAsset } from './compiler'
import { withOrWithoutExtras } from './extras'
import { localizeFigureError } from './figureErrors'
import { siteFinerMaster, WAITING_FOR_FINER } from './finerPicture'
import { siteOwnFace } from './ownFace'

export type {
  ImportedRigAsset,
  RigAssetCompileEvent,
  RigAssetPreflight,
} from './compiler'

/**
 * The figure's asset postprocess, against this site's API and in its language.
 * Called by the names the public mechanism has too (`prepareRigPsdImport`, not
 * `postprocessRigPsd`): docs/development/BUILD.md.
 */
async function prepareSitePsd(
  file: File,
  options: Omit<RigPsdImportOptions, 'apiUrl'> & { ownFace?: OwnFaceOptions, finerMasterUrl?: string },
): Promise<PreparedRigPsdImport> {
  try {
    return await prepareRigPsdImport(file, { ...options, apiUrl: API_URL })
  } catch (error) {
    throw localizeFigureError(error)
  }
}

export async function preflightRigPsdAsset(
  file: File,
  sourceMasterAssetId: string,
  onStage?: (event: RigAssetCompileEvent) => void,
  sourceGenerationFingerprint?: string,
  signal?: AbortSignal,
  expressions?: RigPsdImportOptions['expressions'],
  armVariants?: RigPsdImportOptions['armVariants'],
  /** Drawings of her own eyes and mouth the owner asked to have made anew. */
  redrawOwnFace?: readonly string[],
  /** Has the portrait enlarged for the head when that was not done yet and it may be, and waits for it a while. */
  makeFiner = false,
): Promise<RigAssetPreflight> {
  // Whatever ends the import, cancelled or failed beside it, the picture is no longer asked after, and is let go.
  const over = new AbortController()
  const finding = siteFinerMaster(
    { sourceMasterAssetId, sourceGenerationFingerprint },
    {
      make: makeFiner,
      signal: signal ? AbortSignal.any([signal, over.signal]) : over.signal,
      onWait: () => onStage?.(WAITING_FOR_FINER),
    },
  )
  try {
    const [skeleton, ownFace, finer] = await Promise.all([
      // Bound to the joints found on the worn bust, when that is this portrait.
      getSiteSkeleton(),
      siteOwnFace(signal, redrawOwnFace),
      finding,
    ])
    return await withOrWithoutExtras({ finer, ownFace }, { signal, onStage }, ({ finerMasterUrl, ownFace, prepare, preview }) =>
      preflightRigAsset(
        file,
        sourceMasterAssetId,
        {
          prepare: (psd, options) => prepare(() => prepareSitePsd(psd, {
            ...options,
            profile: 'bust',
            skeleton: skeleton ?? undefined,
            armVariants,
            ...(ownFace && { ownFace }),
            ...(finerMasterUrl && { finerMasterUrl }),
          })),
          preview: (...asked) => preview(() => previewMeropeRigImport(...asked)),
        },
        onStage,
        sourceGenerationFingerprint,
        signal,
        expressions,
      ))
  } finally {
    over.abort()
    void finding.then(({ release }) => release(), () => {})
  }
}

export async function commitRigPsdAsset(
  preflight: RigAssetPreflight,
  onStage?: (event: RigAssetCompileEvent) => void,
): Promise<ImportedRigAsset> {
  return persistRigAsset(preflight, importMeropeRig, onStage)
}

/** A full-body set's picture, imported into that set. */
export async function preflightFullBodyPsdAsset(
  outfitId: string,
  file: File,
  sourceMasterAssetId: string,
  sourceGenerationFingerprint?: string,
  onStage?: (event: RigAssetCompileEvent) => void,
  signal?: AbortSignal,
  armVariants?: RigPsdImportOptions['armVariants'],
): Promise<RigAssetPreflight> {
  const [skeleton, picture] = await Promise.all([
    getFullBodySkeleton(outfitId),
    getFullBodyFigurePicture(outfitId),
  ])
  // A figure decomposed in tiles was cut from its enlarged picture: checked against that.
  const referenceUrl = picture ? URL.createObjectURL(picture) : undefined
  try {
    return await preflightRigAsset(
      file,
      sourceMasterAssetId,
      {
        prepare: (psd, options) =>
          prepareSitePsd(psd, {
            ...options,
            expressions: [],
            profile: 'fullBody',
            skeleton: skeleton ?? undefined,
            referenceUrl,
            // Drawn on the enlarged picture, which is what the asset postprocess checks against.
            armVariants,
          }),
        preview: fullBodyRigImport(outfitId).preview,
      },
      onStage,
      sourceGenerationFingerprint,
      signal,
    )
  } finally {
    if (referenceUrl) URL.revokeObjectURL(referenceUrl)
  }
}

export async function commitFullBodyPsdAsset(
  outfitId: string,
  preflight: RigAssetPreflight,
  onStage?: (event: RigAssetCompileEvent) => void,
): Promise<ImportedRigAsset> {
  return persistRigAsset(preflight, fullBodyRigImport(outfitId).commit, onStage)
}
