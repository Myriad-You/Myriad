import type { RefObject } from 'react'
import { useEffect, useRef } from 'react'

/**
 * Moves focus to `target` when `when` changes to a truthy value, the focus
 * was last inside `panel`, and it has been left with nothing: on the page
 * itself (the control that had it was removed) or on a control that has just
 * been disabled. Focus the user put elsewhere, or let go of on purpose, stays
 * where it is; the page does not scroll to `target`.
 */
export function useStrandedFocus(
  panel: RefObject<HTMLElement | null>,
  target: RefObject<HTMLElement | null>,
  when: unknown,
): void {
  // The element inside the panel that had the focus last; null once it went elsewhere.
  const lastInside = useRef<Element | null>(null)
  useEffect(() => {
    const focusIn = (event: FocusEvent) => {
      const into = event.target as Node | null
      lastInside.current = into && panel.current?.contains(into) ? (into as Element) : null
    }
    const focusOut = (event: FocusEvent) => {
      const from = event.target as HTMLButtonElement | null
      if (event.relatedTarget || !from || from !== lastInside.current) return
      // Let go of on purpose (a press on nothing focusable) while it still stands and is usable.
      if (from.isConnected && from.disabled !== true) lastInside.current = null
    }
    document.addEventListener('focusin', focusIn)
    document.addEventListener('focusout', focusOut)
    return () => {
      document.removeEventListener('focusin', focusIn)
      document.removeEventListener('focusout', focusOut)
    }
  }, [panel])
  useEffect(() => {
    if (!when || !lastInside.current) return
    const focused = document.activeElement
    const stranded = !focused || focused === document.body || (focused === lastInside.current && (focused as HTMLButtonElement).disabled === true)
    if (stranded) target.current?.focus({ preventScroll: true })
  }, [target, when])
}
