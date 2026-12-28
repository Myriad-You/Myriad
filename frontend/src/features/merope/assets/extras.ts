import type { PreparedRigPsdImport } from '@myriad/figure/rig'
import type { RigAssetCompileEvent } from './compiler'
import type { SiteFiner, WithFinePixels } from './finerPicture'
import type { OwnFaceOptions, WithOwnFace } from './ownFace'
import { MAX_ATLAS_BYTES } from './compiler'

/** What a bust may be given beyond the split itself: nothing of either keeps a figure out. */
export interface RigExtras {
  finer?: SiteFiner
  ownFace?: OwnFaceOptions
}

/** What one try's postprocess is given, and the calls of it that have to be known of here. */
export interface RigTry {
  finerMasterUrl?: string
  ownFace?: OwnFaceOptions
  prepare: (make: () => Promise<PreparedRigPsdImport>) => Promise<PreparedRigPsdImport>
  preview: <Answer>(ask: () => Promise<Answer>) => Promise<Answer>
}

type Made = WithFinePixels & WithOwnFace

/**
 * Runs a preflight with the finer picture and with eyes and a mouth of her own,
 * where there are any, and again without what may be why the figure does not go
 * in.
 *
 * Each preview may pay for another chest estimate, so a figure is previewed
 * twice at most. The server does not say which of the two it refused a package
 * for: once refused, both are left out, and the second preview is of the figure
 * as it always was. What fails before a preview was asked for (the postprocess
 * failed, the atlas is too heavy) costs nothing but time: the finer picture is
 * left out first, then hers.
 *
 * A request that failed, a cancel, and a figure that has neither are thrown as
 * they are.
 */
export async function withOrWithoutExtras<Preflight>(
  { finer, ownFace }: RigExtras,
  { signal, onStage }: { signal?: AbortSignal, onStage?: (event: RigAssetCompileEvent) => void },
  run: (attempt: RigTry) => Promise<Preflight>,
): Promise<Preflight> {
  let finerMasterUrl = finer?.url
  let drawn = ownFace
  let limited = false
  /** What is said of hers once they are left out. */
  let without: WithOwnFace['ownFace']

  const draw: OwnFaceOptions['draw'] = async (request) => {
    onStage?.({ stage: 'pack-atlas', status: 'started', drawing: 'own-face' })
    try {
      return await ownFace!.draw(request)
    } catch (error) {
      if ((error as { code?: unknown } | null)?.code === 'own_face_daily_limit') limited = true
      throw error
    }
  }

  while (true) {
    let fine = false
    let laid = false
    let previewed = false
    let said: WithOwnFace['ownFace']
    try {
      return await run({
        ...(finerMasterUrl && { finerMasterUrl }),
        ...(drawn && { ownFace: { draw } }),
        prepare: async (make) => {
          // It may fail for the finer picture alone: out of time or memory, say.
          fine = finerMasterUrl !== undefined
          const made: Made = await make()
          fine = made.finePixels?.density === 2
          laid = Boolean(made.ownFace?.eyes || made.ownFace?.mouth)
          said = made.ownFace && limited ? { ...made.ownFace, limited } : made.ownFace
          // Said before the preview is asked for: it is paid for.
          if ((fine || laid) && made.atlas.size > MAX_ATLAS_BYTES) throw new Error('Rig atlas exceeds 20 MB')
          const report = without ?? said
          const told: Made = {
            ...made,
            ...(report && { ownFace: report }),
            ...(finer?.paintedFine && !fine && { losesPainting: true }),
          }
          return told
        },
        preview: (ask) => {
          previewed = true
          return ask()
        },
      })
    } catch (error) {
      signal?.throwIfAborted()
      const { name, status } = (error ?? {}) as { name?: unknown, status?: unknown }
      const forWhatItIs = name !== 'AbortError' && (status === undefined || status === 400)
      if (!forWhatItIs || (!fine && !laid)) throw error
      if (previewed || !fine) {
        drawn = undefined
        without = laid && said ? { eyes: false, mouth: false, asked: said.asked, limited } : said
      }
      finerMasterUrl = undefined
    }
  }
}
