import { apiService } from '../../services/api'
import { PREFIX, RIG_MUTATION_TIMEOUT_MS } from './api'

const PATH = `${PREFIX}/see-through/finer-picture`
const FINER_PICTURE_TIMEOUT_MS = 15_000

/** The worn bust's portrait, as an import names it. */
export interface FinerPicturePortrait {
  sourceMasterAssetId: string
  sourceGenerationFingerprint?: string
}

/** The portrait is fine enough itself, its enlarged one is there, is being made, or there is none. */
export type FinerPictureState = 'original' | 'ready' | 'making' | 'none'

/** How the portrait's finer picture stands; `make`: one it lacks is begun. */
export async function askFinerPicture(portrait: FinerPicturePortrait, make: boolean, signal?: AbortSignal): Promise<FinerPictureState> {
  const data = await apiService.post<{ state: FinerPictureState }>(PATH, { ...portrait, make }, { timeout: FINER_PICTURE_TIMEOUT_MS, signal })
  return data.state
}

export function finerPicture(portrait: FinerPicturePortrait, signal?: AbortSignal): Promise<Blob> {
  return apiService.get<Blob>(PATH, { params: { ...portrait }, responseType: 'blob', timeout: RIG_MUTATION_TIMEOUT_MS, signal })
}
