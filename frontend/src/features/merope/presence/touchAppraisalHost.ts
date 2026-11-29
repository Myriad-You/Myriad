import type { MotionRuntime } from '@myriad/figure/motion'
import { TouchAppraisal, TouchEncounter } from '@myriad/figure/interaction'
import { apiService } from '../../../services/api'
import { getCSRFToken } from '../../../utils/csrf'
import { figureChannel } from '../figureChannel'
import { reportPresence } from '../perception/inbound'
import { perceptionRegistry } from '../perception/registry'

/** The runtime's touch source, as whichever figure is installed gives it (the closed one's or the public one's). */
type RuntimeTouch = MotionRuntime['touch']

export function createTouchAppraisal(owner: string, source: RuntimeTouch) {
  let generation = figureChannel.generation()
  let completion: AbortController | null = null
  const encounter = new TouchEncounter(summary => {
    if (document.visibilityState !== 'visible') return
    source.expectSpeech(owner, summary.displayedReaction, performance.now())
    const capturedAt = Date.now()
    perceptionRegistry.replace({ sourceId: 'avatar-touch', kind: 'pointer', privacy: 'local',
      capturedAt, expiresAt: capturedAt + 20_000,
      summary: 'Completed contact with the displayed avatar; intention unknown.',
      safeFacts: { ...summary, displayedReaction: summary.displayedReaction ?? 'unobserved',
        completed: true, intention: 'unknown' } })
    completion?.abort()
    const controller = new AbortController()
    completion = controller
    const timeout = setTimeout(() => controller.abort(), 4000)
    void (async () => {
      await reportPresence('avatar-touch')
      // No token means no signed-in session: the addressee endpoints are not for guests.
      const token = await getCSRFToken()
      if (!token || controller.signal.aborted || document.visibilityState !== 'visible') return
      await apiService.post('/agent/addressee/touch/complete', summary, { signal: controller.signal })
    })().catch(() => {}).finally(() => {
      clearTimeout(timeout)
      if (completion === controller) completion = null
    })
  })
  const appraisal = new TouchAppraisal({
    now: () => performance.now(),
    request: async (summary, signal) => {
      generation = figureChannel.generation()
      const displayedReaction = source.displayedReaction(owner, contactId)
      const token = await getCSRFToken()
      if (signal.aborted || !token) return null
      return apiService.post<any>('/agent/addressee/touch', { ...summary, displayedReaction }, { signal })
        .catch(() => null)
    },
    apply: (revision, reaction) => {
      if (document.visibilityState !== 'visible' || figureChannel.generation() !== generation) return
      source.refine(owner, revision, reaction, performance.now())
    },
  })
  const cancel = () => {
    source.cancelExpectedSpeech(owner)
    appraisal.cancel(); encounter.cancel(); completion?.abort(); completion = null
    perceptionRegistry.forget('avatar-touch')
    void reportPresence('avatar-touch')
  }
  let contactId = -1
  return {
    observe: (touch: Parameters<TouchAppraisal['observe']>[0], revision: number) => {
      contactId = touch.id
      appraisal.observe(touch, revision)
      encounter.observe(touch, source.displayedReaction(owner, touch.id))
    },
    cancel,
    dispose: () => { cancel(); appraisal.dispose() },
  }
}
