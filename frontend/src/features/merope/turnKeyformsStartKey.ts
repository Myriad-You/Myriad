import { safeRandomUUID } from '../../utils/uuid'

/**
 * The `Idempotency-Key` of a turn-keys start whose answer has not come back,
 * kept per request in this tab's sessionStorage. A start sent again before an
 * answer (the same press retried, a second press of the same choices, the
 * page reloaded meanwhile) goes under the same key, so the server gives the
 * job the first one made, if it made one, instead of a second paid job. Once
 * the server has answered, the key is let go and the next press is a new
 * start. Another tab has its own keys: the server joins a job already running
 * for the same portrait instead.
 */

const STORAGE_KEY = 'myriad-turn-keyforms-starts'
/** A start still unanswered after this long is not the one a press now repeats. */
const PENDING_MS = 60 * 60 * 1000

type Pending = Record<string, { key: string; at: number }>

/** Where the keys live when sessionStorage cannot be used. */
let inMemory: Pending = {}

function read(): Pending {
  try {
    const raw = globalThis.sessionStorage?.getItem(STORAGE_KEY)
    if (raw) return JSON.parse(raw) as Pending
  } catch {
    // Storage refused (private mode, quota): this page's memory keeps the keys.
  }
  return inMemory
}

function write(pending: Pending) {
  inMemory = pending
  try {
    if (Object.keys(pending).length === 0) globalThis.sessionStorage?.removeItem(STORAGE_KEY)
    else globalThis.sessionStorage?.setItem(STORAGE_KEY, JSON.stringify(pending))
  } catch {
    // Kept in memory only.
  }
}

/** The key `request` goes under: the one of its start still unanswered, else a new one, kept until answered. */
export function startKeyFor(request: string): string {
  const now = Date.now()
  const pending = Object.fromEntries(Object.entries(read()).filter(([, entry]) => now - entry.at < PENDING_MS))
  const kept = pending[request]
  if (kept) return kept.key
  const key = `rig-${safeRandomUUID()}`
  write({ ...pending, [request]: { key, at: now } })
  return key
}

/** The server answered the start `request` sent under `key`: the next one is a new start. */
export function startAnswered(request: string, key: string) {
  const pending = read()
  if (pending[request]?.key !== key) return
  const { [request]: _answered, ...rest } = pending
  write(rest)
}
