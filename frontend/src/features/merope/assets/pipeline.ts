import type { PreparedRigPsdImport, RigPsdImportOptions } from '@myriad/figure/rig'
import type {
  ImportedRigAsset,
  RigAssetCompileEvent,
  RigAssetPreflight,
} from './compiler'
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
import { localizeFigureError } from './figureErrors'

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
  options: Omit<RigPsdImportOptions, 'apiUrl'>,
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
): Promise<RigAssetPreflight> {
  // Bound to the joints found on the worn bust, when that is this portrait.
  const skeleton = await getSiteSkeleton()
  return preflightRigAsset(
    file,
    sourceMasterAssetId,
    {
      prepare: (psd, options) =>
        prepareSitePsd(psd, { ...options, profile: 'bust', skeleton: skeleton ?? undefined, armVariants }),
      preview: previewMeropeRigImport,
    },
    onStage,
    sourceGenerationFingerprint,
    signal,
    expressions,
  )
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
