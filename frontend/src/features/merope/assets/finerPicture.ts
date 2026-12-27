import type { PreparedRigPsdImport } from '@myriad/figure/rig'
import type { FinerPicturePortrait } from '../finerPictureApi'
import type { RigAssetCompileEvent } from './compiler'
import { askFinerPicture, finerPicture } from '../finerPictureApi'
import { pause } from './pause'

/**
 * A bust's head drawn with twice the pixels, from a finer picture of its
 * portrait: the portrait itself when it is large, or one the server had
 * enlarged. Nothing of it keeps a figure out: without the picture, or when the
 * figure made with it cannot go in (`withOrWithoutExtras`), the figure is the
 * one it always was.
 *
 * The closed figure's shapes (`finerMasterUrl` in, `finePixels` out), said here
 * until the installed mechanism declares them too: an older one leaves the
 * address alone and says nothing of it.
 */
export type WithFinePixels = PreparedRigPsdImport & {
  finePixels?: { density: number, reason?: string }
  /** Set here: the head painted over by hand on the figure worn now does not carry over to this one, which is not fine. */
  losesPainting?: boolean
}

/** What the server has for a finer picture of a portrait. */
export interface SiteFiner {
  /** None when there is no picture. */
  url?: string
  /** The figure worn now has its head painted over on a fine package. */
  paintedFine: boolean
  /** Lets the picture go once the postprocess is done with it. */
  release: () => void
}

const ASK_EVERY_MS = 3000
/** An enlargement takes the Space about a minute, longer behind another. */
const WAIT_AT_MOST_MS = 90_000
/** As long as the server gives one enlargement: a portrait waited for in vain is not waited for again within it. */
const NOT_WAITED_FOR_AGAIN_MS = 10 * 60_000

/** When each portrait was last waited for in vain, on this page. */
const waitedInVain = new Map<string, number>()

interface Waiting {
  /** Has the server make the picture when it has none, and waits for it a while. */
  make: boolean
  signal?: AbortSignal
  onWait?: () => void
}

/**
 * The portrait's finer picture as the server has it, with no `url` when it has
 * none or does not say. One that did not come in time is not waited for on the
 * next import either; it is used once it is there.
 */
export async function siteFinerMaster(
  portrait: FinerPicturePortrait,
  { make, signal, onWait }: Waiting,
  every = ASK_EVERY_MS,
  atMost = WAIT_AT_MOST_MS,
): Promise<SiteFiner> {
  const finer: SiteFiner = { paintedFine: false, release: () => {} }
  const key = JSON.stringify([portrait.sourceMasterAssetId, portrait.sourceGenerationFingerprint])
  try {
    const began = performance.now()
    const inVain = waitedInVain.get(key)
    const waits = make && !(inVain !== undefined && began - inVain < NOT_WAITED_FOR_AGAIN_MS)
    const until = began + (waits ? atMost : 0)
    let { state, paintedFine } = await askFinerPicture(portrait, make, signal)
    finer.paintedFine = paintedFine === true
    let waited = false
    while (state === 'making' && performance.now() + every <= until) {
      waited = true
      onWait?.()
      await pause(every, signal)
      // Asked for already: one that failed meanwhile is not begun again.
      state = (await askFinerPicture(portrait, false, signal)).state
    }
    if (state === 'original') return { ...finer, url: portrait.sourceMasterAssetId }
    if (state !== 'ready') {
      if (waited) waitedInVain.set(key, performance.now())
      return finer
    }
    waitedInVain.delete(key)
    // The Worker's own request would not carry the session.
    const picture = await finerPicture(portrait, signal)
    const url = URL.createObjectURL(picture)
    return { ...finer, url, release: () => URL.revokeObjectURL(url) }
  } catch {
    signal?.throwIfAborted()
    return finer
  }
}

/** What the step says while the enlarged picture is waited for. */
export const WAITING_FOR_FINER: RigAssetCompileEvent = { stage: 'validate-source', status: 'started', drawing: 'finer-picture' }
