import type { RefObject } from 'react'
import { useEffect } from 'react'

/**
 * Moves focus to `target` when `when` changes to a truthy value and the focus
 * was left with nothing: on the page itself (the control that had it was
 * removed) or on a control that has just been disabled.
 */
export function useStrandedFocus(target: RefObject<HTMLElement | null>, when: unknown): void {
  useEffect(() => {
    if (!when) return
    const focused = document.activeElement
    const stranded = !focused || focused === document.body || (focused as HTMLButtonElement).disabled === true
    if (stranded) target.current?.focus()
  }, [target, when])
}
