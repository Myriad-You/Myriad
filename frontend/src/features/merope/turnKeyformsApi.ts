import type { SeeThroughDecomposeInput } from './api'
import { attachTurnKeyforms, isDocumentTurnKeyforms } from '@myriad/figure/rig'
import { currentCopy } from '../../i18n/localeCopy'
import { ApiError, apiService } from '../../services/api'
import { fullBodyPath, MeropeApiError, meropeError, PREFIX, SEE_THROUGH_TIMEOUT_MS, seeThroughError } from './api'
import { startAnswered, startKeyFor, startsPickedUp, startSubject } from './turnKeyformsStartKey'

/** What the asking page puts on a job's result beside its keys: the redrawn expressions, the gesture arms. */
export interface TurnKeyformsBeside {
  expressions: boolean
  arms: boolean
}

/**
 * What a job was asked for: the choices that decide what it draws, decomposes
 * and fits. A page picking the job up shows and uses these, not its own boxes.
 */
export interface TurnKeyformsAsked {
  /** The head's turn keyed; says nothing of a kept job used again. */
  head: boolean
  /** A standing figure's body keyed; says nothing of a kept job used again. */
  body: boolean
  /** The bust split once, no keys. */
  plain: boolean
  /** The kept job used instead of drawing and decomposing anew. */
  fromArchive: TurnArchiveUse | null
  /** Whether the asking page puts redrawn expressions on the result; null when it did not say. */
  expressions: boolean | null
  /** The same of the gesture arms. */
  arms: boolean | null
}

/**
 * Where a turn-keys job stands: generating the four turned drawings,
 * decomposing all five, fitting. A standing figure's is enlarged first and
 * stitched from its tiles last, its body's keys made alongside (`body`).
 */
export interface TurnKeyformsStatus {
  jobId: string
  stage: 'upscaling' | 'generating' | 'decomposing' | 'fitting' | 'stitching' | 'done' | 'failed'
  done: number
  total: number
  seconds: number
  error?: { error?: string; code?: string } | null
  /** The archive the finished job was kept as. */
  archiveId?: string | null
  /**
   * Done with a result that was to be kept but could not be saved on the
   * server (for example a full disk): handed out, not among the archives.
   * Absent from a server that does not report it.
   */
  notKept?: boolean
  /**
   * Which part of the work the stage belongs to: the worn bust's, a standing
   * figure's own or its head's, waiting on its body, a refit, a loaded archive.
   * Absent from a server before it was reported.
   */
  phase?: 'bust' | 'figure' | 'head' | 'body' | 'refit' | 'load' | 'plain'
  /** A standing figure's body keys, made alongside its head's: none until they start. */
  body?: {
    motion: 'turn' | 'weight'
    stage: 'generating' | 'decomposing' | 'fitting' | 'done' | 'failed'
    done: number
    total: number
  } | null
  /** What the job was asked for. Absent from a server that does not report it. */
  asked?: TurnKeyformsAsked
  /**
   * A cancel was asked of the job: from this page, another tab, or before a
   * reload. It stays true once the job has ended, however it ended: a job asked
   * to cancel may still finish first. Read with `stage` (stopping while it
   * runs). Absent from a server that does not report it.
   */
  cancelRequested?: boolean
  /**
   * Set by this client, not the server: the job is the portrait's job running
   * with other choices, followed in place of the start this page asked for
   * (TURN_KEYFORMS_OTHER_RUNNING). What it makes is what `asked` says.
   */
  followedInstead?: boolean
}

/** A finished turn-keys job kept on the server: its drawings, decompositions and keys. */
export interface TurnArchive {
  id: string
  createdAt: string
  /** null: the worn bust. */
  outfitId: string | null
  sourceMasterAssetId: string
  /** The archive this one was refitted from. */
  parent: string | null
  /** Turned drawings drawn again after the Space's check. */
  redrawn: string[]
  bytes: number
  /** A figure's body motions keyed beside its head; null for a bust or a figure kept before they were recorded. */
  bodyMotions?: Array<'turn' | 'weight'> | null
  /** Whether its portrait is still the slot's current one (only then can it be refitted and imported). */
  current: boolean
}

/** A kept job to use: fitted again with the Space's current fit, or loaded as it was. */
export interface TurnArchiveUse {
  id: string
  refit: boolean
}

const ARCHIVES = `${PREFIX}/see-through/turn-archives`

const TURN_KEYFORMS_POLL_MS = 5000
/**
 * Polls that may fail in a row (a dropped connection, the server restarting,
 * a 404 from something in front of the server) before giving up. Reading a
 * job's status costs nothing, so a failed read is asked again on its own; a
 * job the server says it no longer has is not started again here
 * (TURN_KEYFORMS_LOST).
 */
const TURN_KEYFORMS_POLL_FAILURES = 24
/**
 * Times a start is sent when no answer came back (a dropped connection, a
 * timeout, a gateway, a server error). Each goes under the same
 * `Idempotency-Key`, and before each re-send, and after the last try, the job
 * the server has for the portrait is read (runningTurnKeyformsFor) and taken
 * instead when there is one. So a start sent again on its own makes no second
 * job while the first one's is queued, running, done, or failed or cancelled
 * with no page told yet: the key gives it back or the read finds it. One more
 * job can be started when that job failed or was cancelled (the key is then
 * free) and the read does not return it either: its end was already told to
 * another page, the caller's latest job is one for another portrait or set,
 * or the read itself fails.
 */
const TURN_KEYFORMS_START_TRIES = 3
/**
 * Seconds by which an ended job found by the read may have run longer than
 * this start has been trying and still be taken as its own. Its age is whole
 * seconds the server measured from its record, this start's is measured here
 * from just before the first try, so a job the first try made is never older;
 * the margin only absorbs the rounding and the read's own time.
 */
const TURN_KEYFORMS_FOUND_SLACK_S = 5
/** Four drawings, a figure's eight decompositions and a fit: well under an hour and a half. */
const TURN_KEYFORMS_LIMIT_MS = 90 * 60 * 1000

/**
 * The code of a job the server no longer has for its page: no such job, or
 * its result no longer to be had; a job interrupted when the process running
 * it went away (`TURN_KEYFORMS_INTERRUPTED`) is shown the same. Only the user
 * starts another.
 */
export const TURN_KEYFORMS_LOST = 'turn_keyforms_missing'
/** The code of a job that ended cancelled. */
export const TURN_KEYFORMS_CANCELLED = 'turn_keyforms_cancelled'
/**
 * A job interrupted when the process running it went away and not run again:
 * one the server could not take up again (no record to run it from, its time
 * or its runs used up). One it takes up again reads as running, never this.
 */
export const TURN_KEYFORMS_INTERRUPTED = 'turn_keyforms_interrupted'

/**
 * A start refused because a job of the same portrait is running with other
 * choices; the answer names it (`jobId`), and the page follows that job.
 */
export const TURN_KEYFORMS_OTHER_RUNNING = 'turn_keyforms_other_running'

/** The job a start refused with TURN_KEYFORMS_OTHER_RUNNING names, to follow instead; null for any other answer. */
function runningInstead(reason: ApiError): string | null {
  if (reason.status !== 409 || reason.code !== TURN_KEYFORMS_OTHER_RUNNING) return null
  const body = reason.body
  const jobId = body && typeof body === 'object' ? (body as { jobId?: unknown }).jobId : undefined
  return typeof jobId === 'string' && jobId !== '' ? jobId : null
}

/**
 * Whether a job the server has for the portrait was asked as this start
 * asks (`mine`): the same kept job, or the same split and parts; and the same
 * drawings beside it where both said. A job that does not say is taken as
 * asked the same way (a server before it reported).
 */
export function askedAlike(asked: TurnKeyformsAsked | undefined, mine: TurnKeyformsAsked): boolean {
  if (!asked) return true
  if (asked.fromArchive || mine.fromArchive) {
    if (asked.fromArchive?.id !== mine.fromArchive?.id || asked.fromArchive?.refit !== mine.fromArchive?.refit) return false
  } else if (asked.plain !== mine.plain || asked.head !== mine.head || asked.body !== mine.body) {
    return false
  }
  const differs = (a: boolean | null, b: boolean | null) => a !== null && b !== null && a !== b
  return !differs(asked.expressions, mine.expressions) && !differs(asked.arms, mine.arms)
}

/** Whether `reason` is a job the server no longer has (TURN_KEYFORMS_LOST). */
export function isTurnKeyformsLost(reason: unknown): boolean {
  return reason instanceof MeropeApiError && reason.code === TURN_KEYFORMS_LOST
}

/** Whether `reason` is a job that ended cancelled. */
export function isTurnKeyformsCancelled(reason: unknown): boolean {
  return reason instanceof MeropeApiError && reason.code === TURN_KEYFORMS_CANCELLED
}

/**
 * Codes a start is refused with on a 5xx before it claims a job: the
 * See-through client could not be set up (`see_through_upstream_failed`, a
 * 502). The start reaches no Space before its claim, so it gives no other
 * See-through code.
 */
const REFUSED_BEFORE_CLAIM = new Set(['see_through_upstream_failed'])

/**
 * The server refused the start, so no job is under its key: a 4xx other than
 * 408, or a 5xx carrying a refusal before the claim. Anything else (no
 * answer, a timeout, any other 5xx or status) may be a lost answer to a start
 * that made its job.
 */
function startRefused(reason: ApiError): boolean {
  if (reason.status >= 400 && reason.status < 500) return reason.status !== 408
  return reason.status >= 500 && REFUSED_BEFORE_CLAIM.has(reason.code ?? '')
}

/**
 * The 404 codes by which the server says it no longer has the job for this
 * page, shown as lost with Start again: no such job (`turn_keyforms_missing`),
 * and a job interrupted when the process running it went away that the
 * server did not run again (`turn_keyforms_interrupted`). Any other 404 (none,
 * a proxy's, a code not listed) is a read that did not get through.
 */
const LOST_CODES: ReadonlySet<string> = new Set([TURN_KEYFORMS_LOST, TURN_KEYFORMS_INTERRUPTED])

/** The server's own answer that it no longer has the job. */
function saysLost(reason: ApiError): boolean {
  return reason.status === 404 && LOST_CODES.has(reason.code ?? '')
}

function jobPath(jobId: string): string {
  return `${PREFIX}/see-through/turn-keyforms/${encodeURIComponent(jobId)}`
}

function lost(): MeropeApiError {
  return new MeropeApiError(currentCopy().merope.rigJobLost, 404, TURN_KEYFORMS_LOST)
}

const pause = () => new Promise((resolve) => setTimeout(resolve, TURN_KEYFORMS_POLL_MS))

/** The choices a job is started with. */
interface TurnKeyformsChoices {
  /** Use this kept job (fitted again, or as it was) instead of drawing and decomposing anew. */
  fromArchive?: TurnArchiveUse
  /** A full-body set's parts to key: its head's turn, its body's turn and weight shift (both when absent). */
  parts?: { head: boolean; body: boolean }
  /** The bust split once without keys: the base its redrawn expressions go on. */
  plain?: boolean
  /** Kept by the job for a page that picks it up. */
  beside?: Partial<TurnKeyformsBeside>
}

/**
 * Splits a portrait with the head's turns keyed: the decomposition, with
 * what the turns uncover baked in, and its keys remembered on the file for
 * the asset postprocess. Polls the server's job until it finishes.
 *
 * The start goes under an `Idempotency-Key` (turnKeyformsStartKey): sent
 * again with no answer, or pressed again before one came, it gives the same
 * job. A job of the same portrait already running with other choices is
 * followed in its place (TURN_KEYFORMS_OTHER_RUNNING): its progress shows, a
 * cancel goes to it, and each of its statuses carries `followedInstead`, so
 * that the page takes what it was asked rather than its own boxes. A job the server no longer has (interrupted by a
 * restart, its result gone) throws TURN_KEYFORMS_LOST and nothing else is
 * started; one cancelled throws TURN_KEYFORMS_CANCELLED.
 */
export async function decomposeWithTurnKeyforms(
  input: Pick<SeeThroughDecomposeInput, 'sourceMasterAssetId' | 'sourceGenerationFingerprint'>,
  options: TurnKeyformsChoices & {
    outfitId?: string
    /** Pick up this job instead of starting one (runningTurnKeyformsFor). */
    resume?: TurnKeyformsStatus
    onStatus?: (status: TurnKeyformsStatus) => void
    signal?: AbortSignal
  } = {},
): Promise<File> {
  // The job followed is another than the one asked for: every status of it says so.
  let followed = false
  const tell = (status: TurnKeyformsStatus) =>
    options.onStatus?.(followed ? { ...status, followedInstead: true } : status)
  const begin = async () => {
    const start = options.fromArchive
      ? `${ARCHIVES}/${encodeURIComponent(options.fromArchive.id)}/${options.fromArchive.refit ? 'refit' : 'load'}`
      : options.outfitId
        ? `${PREFIX}${fullBodyPath(options.outfitId)}/see-through/turn-keyforms`
        : `${PREFIX}/see-through/turn-keyforms`
    // What the page puts on the result rides in the query: the body is what the job does.
    const said = Object.entries(options.beside ?? {}).filter(([, value]) => typeof value === 'boolean')
    const beside = new URLSearchParams(said.map(([key, value]) => [key, String(value)])).toString()
    const path = `${start}${beside ? `?${beside}` : ''}`
    const body = options.fromArchive ? {} : {
      sourceMasterAssetId: input.sourceMasterAssetId,
      ...(input.sourceGenerationFingerprint ? { sourceGenerationFingerprint: input.sourceGenerationFingerprint } : {}),
      ...(options.outfitId && options.parts ? options.parts : {}),
      ...(options.plain ? { plain: true } : {}),
    }
    const request = JSON.stringify([path, body])
    const subject = startSubject(input.sourceMasterAssetId, options.outfitId)
    const key = startKeyFor(request, subject)
    const firstSent = Date.now()
    // What this start asks, as the server keeps it on a job (`asked`).
    const plain = !options.outfitId && Boolean(options.plain)
    const mine: TurnKeyformsAsked = {
      head: (options.outfitId ? options.parts?.head ?? true : true) && !plain,
      body: Boolean(options.outfitId) && (options.parts?.body ?? true),
      plain,
      fromArchive: options.fromArchive ?? null,
      expressions: options.beside?.expressions ?? null,
      arms: options.beside?.arms ?? null,
    }
    /**
     * The job the server has for the portrait, when it may be the one an
     * unanswered try made. One still running may be this start's, or one asked
     * another way (a start now would be told so, TURN_KEYFORMS_OTHER_RUNNING):
     * that one is followed as such. One ended only if begun since the first try.
     */
    const madeMeanwhile = async () => {
      const found = await runningTurnKeyformsFor(input.sourceMasterAssetId, options.outfitId).catch(() => null)
      if (!found) return null
      if (found.stage !== 'done' && found.stage !== 'failed') return found
      const since = (Date.now() - firstSent) / 1000
      return found.seconds <= since + TURN_KEYFORMS_FOUND_SLACK_S ? found : null
    }
    for (let tries = 1; ; tries++) {
      options.signal?.throwIfAborted()
      try {
        const { jobId } = await apiService.post<{ jobId: string }>(path, body, { headers: { 'Idempotency-Key': key } })
        startAnswered(request, key)
        return jobPath(jobId)
      } catch (reason) {
        if (!(reason instanceof ApiError)) throw reason
        // The portrait's job runs with other choices: no job is under this key; that one is followed.
        const running = runningInstead(reason)
        if (running) {
          startAnswered(request, key)
          followed = true
          return jobPath(running)
        }
        // Refused (the same key given for other choices, too many jobs, the Space not reached): no job under this key.
        if (startRefused(reason)) {
          startAnswered(request, key)
          throw reason
        }
        if (tries < TURN_KEYFORMS_START_TRIES) await pause()
        options.signal?.throwIfAborted()
        const found = await madeMeanwhile()
        if (found) {
          startAnswered(request, key)
          startsPickedUp(subject)
          // A job asked another way is followed in this start's place, as one the server names.
          followed = !askedAlike(found.asked, mine)
          tell(found)
          return jobPath(found.jobId)
        }
        // Given up: the key stays, so the next press of the same choices asks for the same job.
        if (tries >= TURN_KEYFORMS_START_TRIES) throw reason
      }
    }
  }
  try {
    const job = options.resume ? jobPath(options.resume.jobId) : await begin()
    let failures = 0
    const deadline = Date.now() + TURN_KEYFORMS_LIMIT_MS
    for (;;) {
      options.signal?.throwIfAborted()
      let status: TurnKeyformsStatus
      try {
        status = await apiService.get<TurnKeyformsStatus>(job)
        failures = 0
      } catch (reason) {
        if (!(reason instanceof ApiError) || Date.now() > deadline) throw reason
        if (saysLost(reason)) throw lost()
        // Not reachable for a moment (a dropped connection, the server restarting, a proxy's 404): read again.
        const passing = reason.status === 0 || reason.status === 404 || reason.status >= 500
        if (passing && ++failures <= TURN_KEYFORMS_POLL_FAILURES) {
          await pause()
          continue
        }
        throw reason
      }
      tell(status)
      if (status.stage === 'done') break
      if (status.stage === 'failed') {
        throw seeThroughError(500, status.error ?? {}, currentCopy().merope.motionSeeThroughUpstream)
      }
      if (Date.now() > deadline) throw new MeropeApiError(currentCopy().merope.motionSeeThroughUpstream, 504)
      await pause()
    }
    // Fetching counts the result as handed over: a page that left meanwhile leaves it for the next.
    options.signal?.throwIfAborted()
    const [psd, keys] = await Promise.all([
      apiService.get<Blob>(`${job}/psd`, { responseType: 'blob', timeout: SEE_THROUGH_TIMEOUT_MS }),
      apiService.get<unknown>(`${job}/keyforms`, { timeout: SEE_THROUGH_TIMEOUT_MS }),
    ]).catch((reason: unknown) => {
      throw reason instanceof ApiError && saysLost(reason) ? lost() : reason
    })
    if (!(psd instanceof Blob) || psd.size === 0) {
      throw new MeropeApiError(currentCopy().merope.motionSeeThroughUpstream, 502)
    }
    const file = new File([psd], 'see-through.psd', { type: 'image/vnd.adobe.photoshop' })
    if (isDocumentTurnKeyforms(keys)) {
      attachTurnKeyforms(file, {
        canvas: keys.canvas,
        keyforms: keys.keyforms,
        ...(keys.bodyKeyforms ? { bodyKeyforms: keys.bodyKeyforms } : {}),
      })
    }
    return file
  } catch (reason) {
    if (reason instanceof MeropeApiError) throw reason
    if (reason instanceof DOMException && reason.name === 'AbortError') throw reason
    if (reason instanceof ApiError && reason.status > 0) {
      throw seeThroughError(reason.status, reason.body, currentCopy().merope.motionSeeThroughUpstream)
    }
    throw meropeError(reason, currentCopy().merope.motionSeeThroughUpstream)
  }
}

/**
 * What asking to cancel a job came to, with its status as the server read it:
 * `stopping`, asked and the job stops where it stands, its poll soon reading
 * it cancelled; `cancelled`, it already was; `finished` and `failed`, it had
 * ended so, and stays as it ended; `lost`, the server no longer has it
 * (TURN_KEYFORMS_LOST).
 */
export type TurnKeyformsCancel =
  | { outcome: 'stopping' | 'cancelled' | 'finished' | 'failed'; status: TurnKeyformsStatus }
  | { outcome: 'lost' }

/**
 * Sets aside how a job ended without a result (failed, cancelled,
 * interrupted): a page opened later no longer shows it.
 */
export async function dismissTurnKeyforms(jobId: string): Promise<void> {
  await apiService.post(`${jobPath(jobId)}/dismiss`, {})
}

/** Asks the server to cancel a job. Throws when the request does not get through, a 404 the server did not say included. */
export async function cancelTurnKeyforms(jobId: string): Promise<TurnKeyformsCancel> {
  let status: TurnKeyformsStatus
  try {
    status = await apiService.post<TurnKeyformsStatus>(`${jobPath(jobId)}/cancel`, {})
  } catch (reason) {
    if (reason instanceof ApiError && saysLost(reason)) return { outcome: 'lost' }
    throw reason
  }
  if (status.stage === 'done') return { outcome: 'finished', status }
  if (status.stage === 'failed') {
    return { outcome: status.error?.code === TURN_KEYFORMS_CANCELLED ? 'cancelled' : 'failed', status }
  }
  return { outcome: 'stopping', status }
}

/**
 * The turn-keys job the server has for this portrait and set (a bust's when
 * `outfitId` is absent) that a page opened or reloaded now picks up, if any:
 * one still running, whose progress shows again without starting another;
 * one done while no page was there, whose result is fetched as any job's; one
 * that failed with no page there, whose failure is shown. A result fetched or
 * a failure shown once is not handed out again.
 */
export async function runningTurnKeyformsFor(sourceMasterAssetId: string, outfitId?: string): Promise<TurnKeyformsStatus | null> {
  if (!sourceMasterAssetId) return null
  const { job } = await apiService.get<{ job: (TurnKeyformsStatus & { sourceMasterAssetId?: string; outfitId?: string | null }) | null }>(
    `${PREFIX}/see-through/turn-keyforms`,
  )
  if (!job || job.sourceMasterAssetId !== sourceMasterAssetId || (job.outfitId ?? undefined) !== outfitId) return null
  return job
}

/** Picks up the job there is for this portrait and set (runningTurnKeyformsFor), as decomposeWithTurnKeyforms; null when there is none. */
export async function resumeTurnKeyforms(
  input: Pick<SeeThroughDecomposeInput, 'sourceMasterAssetId' | 'sourceGenerationFingerprint'>,
  options: { outfitId?: string; onStatus?: (status: TurnKeyformsStatus) => void; signal?: AbortSignal } = {},
): Promise<File | null> {
  const running = await runningTurnKeyformsFor(input.sourceMasterAssetId, options.outfitId)
  if (!running) return null
  // This page now shows that job: a start of the same portrait unanswered before is not repeated under its key.
  startsPickedUp(startSubject(input.sourceMasterAssetId, options.outfitId))
  options.onStatus?.(running)
  return decomposeWithTurnKeyforms(input, { ...options, resume: running })
}

/**
 * The kept turn-keys jobs, newest first, and how many of one portrait's
 * past which the owner is asked to delete some (`advisedPerMaster`): none
 * is ever removed but by the owner.
 */
export async function listTurnArchives(): Promise<{ archives: TurnArchive[]; advisedPerMaster: number }> {
  return apiService.get(ARCHIVES)
}

/** Pieces an uploaded zip is sent in: well under what proxies take in one request. */
const UPLOAD_PIECE_BYTES = 8 * 1024 * 1024

/**
 * Sends a downloaded zip of kept turn keys back, in pieces, to be kept for
 * the slot's current portrait (null outfit: the worn bust); it is refused
 * unless it was made from the same picture. Returns the new archive's id.
 */
export async function uploadTurnArchive(
  zip: Blob,
  outfitId: string | null,
  onProgress?: (sent: number, total: number) => void,
): Promise<string> {
  const upload = Array.from(crypto.getRandomValues(new Uint8Array(16)), (byte) => byte.toString(16).padStart(2, '0')).join('')
  const pieces = `${PREFIX}/see-through/turn-archive-uploads/${upload}`
  for (let offset = 0; offset < zip.size; offset += UPLOAD_PIECE_BYTES) {
    const piece = zip.slice(offset, Math.min(zip.size, offset + UPLOAD_PIECE_BYTES))
    await apiService.put(`${pieces}?offset=${offset}`, piece, { timeout: SEE_THROUGH_TIMEOUT_MS })
    onProgress?.(offset + piece.size, zip.size)
  }
  const finish = outfitId
    ? `${PREFIX}${fullBodyPath(outfitId)}/see-through/turn-archive-uploads/${upload}`
    : pieces
  const { id } = await apiService.post<{ id: string }>(finish, {}, { timeout: SEE_THROUGH_TIMEOUT_MS })
  return id
}

/** Saves a kept job as a zip. */
export async function downloadTurnArchive(id: string): Promise<void> {
  const zip = await apiService.get<Blob>(`${ARCHIVES}/${encodeURIComponent(id)}/zip`, {
    responseType: 'blob',
    timeout: SEE_THROUGH_TIMEOUT_MS,
  })
  const objectUrl = URL.createObjectURL(zip)
  const link = document.createElement('a')
  link.href = objectUrl
  link.download = `turn-keys-${id}.zip`
  document.body.appendChild(link)
  link.click()
  link.remove()
  window.setTimeout(() => URL.revokeObjectURL(objectUrl), 1_000)
}

export async function deleteTurnArchive(id: string): Promise<void> {
  await apiService.delete(`${ARCHIVES}/${encodeURIComponent(id)}`)
}
