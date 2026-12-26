import type { PreparedRigPsdImport } from '@myriad/figure/rig'
import type { FinerPicturePortrait } from '../finerPictureApi'
import type { RigAssetCompileEvent } from './compiler'
import { askFinerPicture, finerPicture } from '../finerPictureApi'
import { MAX_ATLAS_BYTES } from './compiler'
import { pause } from './pause'

/**
 * A bust's head drawn with twice the pixels, from a finer picture of its
 * portrait: the portrait itself when it is large, or one the server had
 * enlarged. Nothing of it keeps a figure out: without the picture, or when the
 * figure made with it cannot go in, the figure is the one it always was.
 *
 * The closed figure's shapes (`finerMasterUrl` in, `finePixels` out), said here
 * until the installed mechanism declares them too: an older one leaves the
 * address alone and says nothing of it.
 */
export type WithFinePixels = PreparedRigPsdImport & {
  finePixels?: { density: number, reason?: string }
}

export interface FinerMaster {
  url: string
  /** Lets the picture go once the postprocess is done with it. */
  release: () => void
}

const ASK_EVERY_MS = 3000
/** An enlargement takes the Space about a minute, longer behind another. */
const WAIT_AT_MOST_MS = 90_000

interface Waiting {
  /** Has the server make the picture when it has none, and waits for it a while. */
  make: boolean
  signal?: AbortSignal
  onWait?: () => void
}

/** The portrait's finer picture as the server has it; nothing when it has none, or does not say. */
export async function siteFinerMaster(
  portrait: FinerPicturePortrait,
  { make, signal, onWait }: Waiting,
  every = ASK_EVERY_MS,
  atMost = WAIT_AT_MOST_MS,
): Promise<FinerMaster | undefined> {
  try {
    const until = performance.now() + (make ? atMost : 0)
    let state = await askFinerPicture(portrait, make, signal)
    while (state === 'making' && performance.now() + every <= until) {
      onWait?.()
      await pause(every, signal)
      // Asked for already: one that failed meanwhile is not begun again.
      state = await askFinerPicture(portrait, false, signal)
    }
    if (state === 'original') return { url: portrait.sourceMasterAssetId, release: () => {} }
    if (state !== 'ready') return undefined
    // The Worker's own request would not carry the session.
    const picture = await finerPicture(portrait, signal)
    const url = URL.createObjectURL(picture)
    return { url, release: () => URL.revokeObjectURL(url) }
  } catch {
    signal?.throwIfAborted()
    return undefined
  }
}

/**
 * Runs a preflight with the finer picture where there is one, and once more
 * without when what it brings may be why the figure does not go in: the
 * postprocess failed with it (out of time or memory, say), or the figure made
 * fine is too heavy to store or refused by the server. `prepare` wraps the
 * postprocess's own call.
 */
export async function withOrWithoutFiner<Preflight>(
  finer: FinerMaster | undefined,
  signal: AbortSignal | undefined,
  run: (
    finerMasterUrl: string | undefined,
    prepare: (make: () => Promise<PreparedRigPsdImport>) => Promise<PreparedRigPsdImport>,
  ) => Promise<Preflight>,
): Promise<Preflight> {
  if (!finer) return run(undefined, (make) => make())
  let fineMayBeWhy = false
  try {
    return await run(finer.url, async (make) => {
      fineMayBeWhy = true
      const made: WithFinePixels = await make()
      fineMayBeWhy = made.finePixels?.density === 2
      // Said before the preview is asked for: it is paid for.
      if (fineMayBeWhy && made.atlas.size > MAX_ATLAS_BYTES) throw new Error('Rig atlas exceeds 20 MB')
      return made
    })
  } catch (error) {
    signal?.throwIfAborted()
    const status = (error as { status?: unknown } | null)?.status
    if (!fineMayBeWhy || (status !== undefined && status !== 400)) throw error
  } finally {
    finer.release()
  }
  return run(undefined, (make) => make())
}

/** What the step says while the enlarged picture is waited for. */
export const WAITING_FOR_FINER: RigAssetCompileEvent = { stage: 'validate-source', status: 'started', drawing: 'finer-picture' }
