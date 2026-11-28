import { safeRandomUUID } from '../../utils/uuid'

/**
 * The `Idempotency-Key` of a turn-keys start whose answer has not come back,
 * kept per request in this tab's sessionStorage. A start sent again before an
 * answer (the same press retried, a second press of the same choices, the
 * page reloaded meanwhile) goes under the same key, so the server gives the
 * job the first one made, if it made one and it has not failed or been
 * cancelled. Once the server has answered, or the job is picked up another
 * way, the key is let go and the next press is a new start. Another tab has
 * its own keys: the server joins a job already running for the same portrait
 * instead.
 */

const STORAGE_KEY = 'myriad-turn-keyforms-starts'
/**
 * How long an unanswered start is the one a press repeats: as long as a page
 * follows a job (TURN_KEYFORMS_LIMIT_MS). Within it, a job the lost start made
 * is running or has just ended, and its key gives that job back. The server
 * lets a job run up to three hours: a press between 90 and 180 minutes goes
 * under a new key, and a job still running for the same portrait is joined by
 * the server rather than started again; one that has ended is not handed back
 * (the server keeps keys for a day, and would otherwise give an old result
 * for the start the user now asks for).
 */
const PENDING_MS = 90 * 60 * 1000

interface Entry {
  key: string
  at: number
  /** The slot and portrait the start is for (`outfit|master`), as a pick-up finds its job. */
  subject: string
}
type Pending = Record<string, Entry>

/** The keys as this page last wrote them; the only copy once sessionStorage has refused a write. */
let inMemory: Pending = {}
let storageRefused = false

function entryOf(value: unknown): Entry | null {
  if (!value || typeof value !== 'object') return null
  const { key, at, subject } = value as Record<string, unknown>
  if (typeof key !== 'string' || !key || typeof at !== 'number' || typeof subject !== 'string') return null
  return { key, at, subject }
}

/** A stored value as entries; anything else (another shape, `null`, not JSON) as none. */
function parse(raw: string): Pending {
  let value: unknown
  try {
    value = JSON.parse(raw)
  } catch {
    return {}
  }
  if (!value || typeof value !== 'object' || Array.isArray(value)) return {}
  const pending: Pending = {}
  for (const [request, entry] of Object.entries(value)) {
    const valid = entryOf(entry)
    if (valid) pending[request] = valid
  }
  return pending
}

function read(): Pending {
  if (storageRefused) return inMemory
  try {
    const raw = globalThis.sessionStorage?.getItem(STORAGE_KEY)
    if (raw != null) return parse(raw)
    if (globalThis.sessionStorage) return {}
  } catch {
    // Storage refused (private mode, policy): this page's memory keeps the keys.
  }
  return inMemory
}

function write(pending: Pending) {
  inMemory = pending
  if (storageRefused) return
  try {
    if (Object.keys(pending).length === 0) globalThis.sessionStorage?.removeItem(STORAGE_KEY)
    else globalThis.sessionStorage?.setItem(STORAGE_KEY, JSON.stringify(pending))
  } catch {
    // What is stored no longer matches: memory is the only copy from now on.
    storageRefused = true
    try {
      globalThis.sessionStorage?.removeItem(STORAGE_KEY)
    } catch {
      // Neither written nor removed: it is not read again.
    }
  }
}

/** The key `request` goes under: the one of its start still unanswered, else a new one, kept until answered. */
export function startKeyFor(request: string, subject: string): string {
  const now = Date.now()
  const pending = Object.fromEntries(Object.entries(read()).filter(([, entry]) => now - entry.at < PENDING_MS))
  const kept = pending[request]
  if (kept) return kept.key
  const key = `rig-${safeRandomUUID()}`
  write({ ...pending, [request]: { key, at: now, subject } })
  return key
}

/** The server answered the start `request` sent under `key`: the next one is a new start. */
export function startAnswered(request: string, key: string) {
  const pending = read()
  if (pending[request]?.key !== key) return
  const { [request]: _answered, ...rest } = pending
  write(rest)
}

/** A job for `subject` was picked up: no unanswered start for it is repeated under its old key. */
export function startsPickedUp(subject: string) {
  const pending = read()
  const rest = Object.fromEntries(Object.entries(pending).filter(([, entry]) => entry.subject !== subject))
  if (Object.keys(rest).length !== Object.keys(pending).length) write(rest)
}

/** The subject a start and a pick-up share: the set (none for the worn bust) and its portrait. */
export function startSubject(sourceMasterAssetId: string, outfitId?: string): string {
  return `${outfitId ?? ''}|${sourceMasterAssetId}`
}
