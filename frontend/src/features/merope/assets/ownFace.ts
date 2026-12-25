import type { PreparedRigPsdImport } from '@myriad/figure/rig'
import type { RigAssetCompileEvent } from './compiler'
import { ANIME25D_PLAYBACK_VERSIONS_READ } from '@myriad-you/figure-player'
import { callOwnFaceDrawingOff, ownFaceDrawing, ownFaceOffered, ownFacePicture, startOwnFaceDrawing } from '../ownFaceApi'

/**
 * Eyes and a mouth of the figure's own, drawn as a bust is imported. The asset
 * postprocess says what to draw and lays in what comes back; the server decides
 * whether anything is drawn (the owner's switch, off unless turned on), pays
 * for it and keeps it. Without them the figure is the one it always was.
 *
 * The closed figure's shapes (`ownFace` of its postprocess, in and out), said
 * here until the public mechanism declares them too: an implementation without
 * them leaves the option alone and says nothing of it.
 */
export interface OwnFaceDrawRequest {
  drawing: string
  /** The figure's face, a square PNG. */
  picture: Blob
  prompt: string
  /** 2 for one asked for once more, because the first could not be used. */
  attempt: 1 | 2
  signal: AbortSignal
}

export interface OwnFaceOptions {
  draw: (request: OwnFaceDrawRequest) => Promise<Blob | null>
}

/** One part of a drawing held to the checks: which of that drawing's tries (from 0), and what was wrong with it. */
interface OwnFaceCheck { part: string, drawing: string, attempt: number, faults: readonly string[] }

export type WithOwnFace = PreparedRigPsdImport & {
  ownFace?: {
    eyes: boolean
    mouth: boolean
    asked: number
    checks?: readonly OwnFaceCheck[]
    /** What passed the checks and the player would not take all the same: another drawing changes nothing of it. */
    refused?: readonly string[]
    /** Set here: something was not drawn, as many having been drawn today as may be. */
    limited?: boolean
  }
}

/**
 * The drawings a part of which passed in neither of its two tries. Both are
 * kept by the server and given again for the same face: importing once more
 * comes to the same, only drawing them anew does not. Whether the eyes passed
 * is the postprocess's to say (`eyes`): it takes both of one drawing, never one
 * of each, which the checks alone do not show.
 */
export function stuckOwnFace(ownFace: WithOwnFace['ownFace']): string[] {
  const checks = ownFace?.checks ?? []
  const eyesPassed = ownFace?.eyes || ownFace?.refused?.includes('eyes')
  const passed = (part: string) => part.startsWith('eye')
    ? eyesPassed
    : checks.some((check) => check.part === part && check.faults.length === 0)
  return [...new Set(checks.filter(({ part, attempt }) => attempt > 0 && !passed(part)).map(({ drawing }) => drawing))]
}

/** How often a drawing is asked after: it takes the model some forty seconds. */
const ASK_EVERY_MS = 2000

function pause(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    signal.throwIfAborted()
    const stop = () => {
      clearTimeout(timer)
      reject(signal.reason)
    }
    const timer = setTimeout(() => {
      signal.removeEventListener('abort', stop)
      resolve()
    }, ms)
    signal.addEventListener('abort', stop, { once: true })
  })
}

/** The versions the player this page plays figures with can read: the server draws for no other. */
const reads = ANIME25D_PLAYBACK_VERSIONS_READ.join(',')

/**
 * One drawing, by the server. It draws on its own and keeps what it drew: a
 * page that goes away loses nothing, and the same drawing asked for again is
 * the one already paid for. Once `signal` is aborted no more is asked for, and
 * the server is told to send nothing more to the model. `again`: a new one,
 * paid for again, in the place of the one kept.
 */
export async function drawOwnFace({ drawing, picture, prompt, attempt, signal }: OwnFaceDrawRequest, again = false, every = ASK_EVERY_MS): Promise<Blob | null> {
  signal.throwIfAborted()
  // The start itself is not cut off: cancelled meanwhile, its `id` is what the server is told to stop by.
  const { id, state } = await startOwnFaceDrawing({ drawing, picture, prompt, attempt, again, reads })
  try {
    let standing = state
    let missed = 0
    while (standing === 'drawing') {
      await pause(every, signal)
      try {
        standing = await ownFaceDrawing(id, signal)
        missed = 0
      } catch (error) {
        signal.throwIfAborted()
        // A look that does not get through says nothing of the drawing.
        if (++missed >= 5) throw error
      }
    }
    return standing === 'ready' ? await ownFacePicture(id, signal) : null
  } catch (error) {
    if (signal.aborted) callOwnFaceDrawingOff(id).catch(() => {})
    throw error
  }
}

/**
 * What the postprocess is given to draw with; nothing where the server offers
 * none, or does not answer. `redraw`: the drawings the owner asked to have new.
 */
export async function siteOwnFace(signal?: AbortSignal, redraw: readonly string[] = []): Promise<OwnFaceOptions | undefined> {
  const offered = await ownFaceOffered(reads, signal).catch(() => false)
  signal?.throwIfAborted()
  return offered ? { draw: (request) => drawOwnFace(request, redraw.includes(request.drawing)) } : undefined
}

/**
 * Runs a preflight with eyes and a mouth of her own where they are offered. A
 * package that has them and is refused for what it is (not for a request that
 * failed) is made once more without: nothing they bring keeps a figure out.
 * `prepared` is told what was made and gives it back with what is to be said of
 * them beside it.
 */
export async function withOrWithoutOwnFace<Preflight>(
  ownFace: OwnFaceOptions | undefined,
  onStage: ((event: RigAssetCompileEvent) => void) | undefined,
  run: (ownFace: OwnFaceOptions | undefined, prepared: (made: WithOwnFace) => WithOwnFace) => Promise<Preflight>,
): Promise<Preflight> {
  if (!ownFace) return run(undefined, (made) => made)
  let laid: WithOwnFace['ownFace']
  let limited = false
  const draw: OwnFaceOptions['draw'] = async (request) => {
    onStage?.({ stage: 'pack-atlas', status: 'started', drawing: 'own-face' })
    try {
      return await ownFace.draw(request)
    } catch (error) {
      if ((error as { code?: unknown } | null)?.code === 'own_face_daily_limit') limited = true
      throw error
    }
  }
  try {
    return await run({ draw }, (made) => {
      if (made.ownFace?.eyes || made.ownFace?.mouth) laid = made.ownFace
      return limited && made.ownFace ? { ...made, ownFace: { ...made.ownFace, limited } } : made
    })
  } catch (error) {
    const status = (error as { status?: unknown } | null)?.status
    if (!laid || (error as Error | null)?.name === 'AbortError' || (status !== undefined && status !== 400)) throw error
    const { asked } = laid
    return run(undefined, (made) => ({ ...made, ownFace: { eyes: false, mouth: false, asked, limited } }))
  }
}
