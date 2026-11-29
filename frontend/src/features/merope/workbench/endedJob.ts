import { useRef, useState } from 'react'
import { dismissTurnKeyforms } from '../turnKeyformsApi'

/**
 * The job whose end without a result (failed, cancelled, interrupted) the
 * page shows, kept until the user dismisses it (`dismiss`, which sets it
 * aside on the server too, so that a page opened later no longer picks it
 * up) or another job starts (`clear`). `shown` follows the job whose
 * statuses the page shows; `end` takes it as the one that ended.
 */
export function useEndedJob(onDismissed: () => void) {
  const shown = useRef<string | null>(null)
  const [ended, setEnded] = useState<string | null>(null)
  return {
    ended,
    shown: (jobId: string) => {
      shown.current = jobId
    },
    end: () => setEnded(shown.current),
    clear: () => {
      shown.current = null
      setEnded(null)
    },
    /** Set aside; left shown when the server could not be told, to be dismissed again. */
    dismiss: async () => {
      if (!ended) return
      try {
        await dismissTurnKeyforms(ended)
      } catch {
        return
      }
      setEnded(null)
      onDismissed()
    },
  }
}
