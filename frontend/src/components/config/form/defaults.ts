export const DEFAULT_CONFIG_FAVORITES = ['platforms', 'ai']

export function loadConfigFavorites(): string[] {
  if (typeof window === 'undefined') return DEFAULT_CONFIG_FAVORITES
  try {
    const saved = localStorage.getItem('config_favorites')
    if (!saved) return DEFAULT_CONFIG_FAVORITES
    const parsed: unknown = JSON.parse(saved)
    if (
      !Array.isArray(parsed) ||
      !parsed.every((item) => typeof item === 'string')
    ) {
      return DEFAULT_CONFIG_FAVORITES
    }
    return Iterator.from(new Set(parsed as string[])).toArray()
  } catch {
    return DEFAULT_CONFIG_FAVORITES
  }
}
