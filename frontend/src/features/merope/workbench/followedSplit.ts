import type { TurnArchiveUse, TurnKeyformsAsked } from '../turnKeyformsApi'
import { useRef, useState } from 'react'
import { isTurnKeyformsCancelled, isTurnKeyformsLost } from '../turnKeyformsApi'
import { boxesOfPickedUp } from './pickedUpSplit'

/** What the user had chosen when a start of theirs was pressed. */
export interface OwnChoices {
  turn: boolean
  body: boolean
  expressions: boolean
  arms: boolean
  fromArchive: TurnArchiveUse | undefined
}

/**
 * A followed job's result as it goes into the preflight: how it was made
 * (`asked`, as the job said; undefined when it did not), and the redrawn
 * expressions and gesture arms it is imported with, as the preflight is
 * asked for them (not as the job asked).
 */
export interface FollowedImport {
  asked: TurnKeyformsAsked | undefined
  expressions: boolean
  arms: boolean
}

/** The setters the page shows its choices with. */
export interface ChoiceSetters {
  setTurn: (value: boolean) => void
  setBody: (value: boolean) => void
  setExpressions: (value: boolean) => void
  setArms: (value: boolean) => void
  setFromArchive: (value: TurnArchiveUse | undefined) => void
}

/** The boxes set as `asked` (boxesOfPickedUp), and the kept job it used. */
export function showAsked(setters: ChoiceSetters, asked: TurnKeyformsAsked) {
  setters.setFromArchive(asked.fromArchive ?? undefined)
  const boxes = boxesOfPickedUp(asked)
  if (boxes.turn !== null) setters.setTurn(boxes.turn)
  if (boxes.body !== null) setters.setBody(boxes.body)
  if (boxes.expressions !== null) setters.setExpressions(boxes.expressions)
  if (boxes.arms !== null) setters.setArms(boxes.arms)
}

/**
 * A start of this page's that was answered with the portrait's job running
 * with other choices (TURN_KEYFORMS_OTHER_RUNNING), followed in its place.
 * While that job runs and while its result is shown, the boxes show what it
 * was asked; the user's own choices are kept apart and are the boxes again
 * once it ends without a result (`ended`), once its result is let go
 * (`release`), and for the next start.
 */
export function useFollowedSplit(setters: ChoiceSetters) {
  // Whether the split shown is a followed one.
  const [following, setFollowing] = useState(false)
  // A followed job's result in the preflight, told beside it (`returned`) until
  // it is let go: the one place the notice of it is kept, so that it goes with it.
  const [madeWith, setMadeWith] = useState<FollowedImport | null>(null)
  const own = useRef<OwnChoices | null>(null)
  const pressed = useRef<OwnChoices | null>(null)
  const restore = () => {
    const choices = own.current
    own.current = null
    setFollowing(false)
    setMadeWith(null)
    if (!choices) return null
    setters.setTurn(choices.turn)
    setters.setBody(choices.body)
    setters.setExpressions(choices.expressions)
    setters.setArms(choices.arms)
    setters.setFromArchive(choices.fromArchive)
    return choices
  }
  return {
    following,
    madeWith,
    /**
     * The followed job's result is back: the boxes are the user's own again
     * (what Start sends), and what goes in (`made`) is told beside it until
     * it is let go; null tells nothing (a cancel was asked: it finished first).
     */
    returned: (made: FollowedImport | null) => {
      restore()
      setMadeWith(made)
    },
    /** The boxes as a job this page did not start was asked (`showAsked`). */
    show: (asked: TurnKeyformsAsked) => showAsked(setters, asked),
    /** A start pressed with `choices`: what is given back should it follow another job. */
    pressed: (choices: OwnChoices) => {
      pressed.current = choices
    },
    /** The followed job's `asked` shown on the boxes; the user's own kept apart, once. */
    follow: (asked: TurnKeyformsAsked | undefined) => {
      if (!own.current) own.current = pressed.current
      setFollowing(true)
      if (asked) showAsked(setters, asked)
    },
    /**
     * The followed job's result is let go (put in, its preflight cancelled,
     * another PSD preflighted, or another start), or it ended without one:
     * the user's own choices are the boxes again, and what a start now is
     * pressed with; what it was made with is no longer told. Null when
     * nothing was followed.
     */
    release: restore,
    /** A box's setter for the user: once they set one, the boxes as they are are theirs. */
    byUser: (set: (value: boolean) => void) => (value: boolean) => {
      own.current = null
      set(value)
    },
    /**
     * A split ended without a result (`reason`): the user's own choices
     * back, and how it ended told as the job followed while that job had not
     * returned (`unreturned`); cancelled by this page (`cancelledHere`), it is
     * told as any cancel.
     */
    ended: (reason: unknown, cancelledHere: boolean, unreturned: boolean) => {
      restore()
      // Ended once its result was back (a failed preflight), or never followed: told as any end.
      if (!unreturned) return undefined
      if (isTurnKeyformsCancelled(reason)) return cancelledHere ? 'cancelled' as const : 'followedCancelled' as const
      return isTurnKeyformsLost(reason) ? 'followedLost' as const : 'followedFailed' as const
    },
  }
}
