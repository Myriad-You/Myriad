import { useState } from 'react'

/** Where `useSessionChoice` keeps its choices, under its key, in this tab. */
function stored(key: string): string | null {
  try {
    return window.sessionStorage.getItem(key)
  } catch {
    return null
  }
}

/**
 * A view choice of the page (a tab, the outfit being managed) kept in this
 * browser tab's session, so that a reload or a remount (a dev server's full
 * reload, a page put back after a long job) opens where the user was. Null
 * is no choice; a stored value `accept` refuses is no choice either.
 */
export function useSessionChoice<T extends string>(
  key: string,
  accept: (value: string) => value is T,
): [T | null, (value: T | null) => void] {
  const [value, setValue] = useState<T | null>(() => {
    const kept = stored(key)
    return kept !== null && accept(kept) ? kept : null
  })
  const choose = (next: T | null) => {
    setValue(next)
    try {
      if (next === null) window.sessionStorage.removeItem(key)
      else window.sessionStorage.setItem(key, next)
    } catch {
      // Storage refused (private mode, quota): the choice holds until the page goes.
    }
  }
  return [value, choose]
}
