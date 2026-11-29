import type { TurnKeyformsStatus } from '../turnKeyformsApi'
import { useRef, useState } from 'react'
import { dismissTurnKeyforms } from '../turnKeyformsApi'

/**
 * How the job the page shows ended. One without a result (failed, cancelled,
 * interrupted) is kept until the user dismisses it (`dismiss`, which sets it
 * aside on the server too, so that a page opened later no longer picks it
 * up) or another job starts (`clear`). One done with a result the server
 * could not keep is said so (`notKept`) until another job starts. `shown`
 * follows the job whose statuses the page shows; `end` takes it as the one
 * that ended without a result.
 */
export function useEndedJob(onDismissed: () => void) {
  const shown = useRef<string | null>(null)
  const [ended, setEnded] = useState<string | null>(null)
  // The last dismiss could not reach the server: said beside the button until it is pressed again.
  const [dismissFailed, setDismissFailed] = useState(false)
  const [notKept, setNotKept] = useState(false)
  return {
    ended,
    dismissFailed,
    notKept,
    shown: (status: TurnKeyformsStatus) => {
      shown.current = status.jobId
      setNotKept(status.stage === 'done' && status.notKept === true)
    },
    end: () => setEnded(shown.current),
    clear: () => {
      shown.current = null
      setEnded(null)
      setDismissFailed(false)
      setNotKept(false)
    },
    /** Set aside; left shown when the server could not be told, with that said, to be dismissed again. */
    dismiss: async () => {
      if (!ended) return
      setDismissFailed(false)
      try {
        await dismissTurnKeyforms(ended)
      } catch {
        setDismissFailed(true)
        return
      }
      setEnded(null)
      onDismissed()
    },
  }
}
