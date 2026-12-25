import { apiService } from '../../services/api'
import { PREFIX, RIG_MUTATION_TIMEOUT_MS } from './api'

const OWN_FACE_TIMEOUT_MS = 15_000

/** Whether an import made now has eyes and a mouth of her own drawn: the owner's switch is on, and this page's player (`reads`) can play them. */
export async function ownFaceOffered(reads: string, signal?: AbortSignal): Promise<boolean> {
  const data = await apiService.get<{ offered?: unknown }>(`${PREFIX}/own-face`, { params: { reads }, timeout: OWN_FACE_TIMEOUT_MS, signal })
  return data.offered === true
}

export type OwnFaceStanding = 'drawing' | 'ready' | 'failed' | 'lost'

/** Asks for one drawing; the server answers once it has taken it up, or that it has it already (`again`: a new one all the same). */
export async function startOwnFaceDrawing(
  { drawing, picture, prompt, attempt, again, reads }: { drawing: string; picture: Blob; prompt: string; attempt: 1 | 2; again: boolean; reads: string },
): Promise<{ id: string; state: OwnFaceStanding }> {
  const body = new FormData()
  body.append('drawing', drawing)
  body.append('attempt', String(attempt))
  body.append('prompt', prompt)
  if (again) body.append('again', '1')
  body.append('picture', picture, 'face.png')
  return apiService.post(`${PREFIX}/own-face/drawings`, body, { params: { reads }, timeout: RIG_MUTATION_TIMEOUT_MS })
}

export async function ownFaceDrawing(id: string, signal: AbortSignal): Promise<OwnFaceStanding> {
  const data = await apiService.get<{ state: OwnFaceStanding }>(`${PREFIX}/own-face/drawings/${id}`, { timeout: OWN_FACE_TIMEOUT_MS, signal })
  return data.state
}

export function ownFacePicture(id: string, signal: AbortSignal): Promise<Blob> {
  return apiService.get<Blob>(`${PREFIX}/own-face/drawings/${id}/picture`, { responseType: 'blob', timeout: RIG_MUTATION_TIMEOUT_MS, signal })
}

/** The import was cancelled: what of a drawing has not gone to the image model yet does not go. */
export async function callOwnFaceDrawingOff(id: string): Promise<void> {
  await apiService.delete(`${PREFIX}/own-face/drawings/${id}`, { timeout: OWN_FACE_TIMEOUT_MS })
}
