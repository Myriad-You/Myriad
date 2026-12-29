import type { MeropeRigManifest } from '@myriad/figure/rig'

/** Whether this portrait moves: it has a playable rig, made for this very picture (not one kept from another). */
export function hasRigFor(
  manifest: Pick<MeropeRigManifest, 'sourceMasterAssetId' | 'anime25dPlayback'> | null | undefined,
  portrait: string | null | undefined,
): boolean {
  if (!manifest || !portrait || manifest.sourceMasterAssetId !== portrait) return false
  return typeof manifest.anime25dPlayback === 'object' && manifest.anime25dPlayback !== null
}
