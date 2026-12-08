import { apiService } from '../api'

/** How the character reads one name aloud, as the site owner sees it. */
export interface NameReading {
  id: number
  written: string
  /** The language of her voice the reading is for: `zh`, `ja` or `en`. */
  lang: string
  reading: string
  commonWord: boolean
  /** `told`, `corrected` or `looked_up`. */
  source: string
  /** `own_private`, `others_private`, `group` or `web`. */
  learnedIn: string
  /** Who told her, only for what she learned in a group. */
  toldBy?: string | null
  updatedAt: string
}

const BASE = '/agent/name-readings'

/** The site owner's list of how she reads names aloud (site owner only). */
export const nameReadingsApi = {
  async list(): Promise<NameReading[]> {
    const { readings } = await apiService.get<{ readings: NameReading[] }>(BASE)
    return readings
  },

  async forget(id: number): Promise<void> {
    await apiService.delete(`${BASE}/${id}`)
  },
}
