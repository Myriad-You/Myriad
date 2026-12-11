import type { Anime25DPlaybackDocument, Anime25DWorkbenchPort, PoseCorrection } from '@myriad/figure/anime25drig'
import type { BehaviorPlan, MotionChannelPolicy, ResolvedScore, RigBearing } from '@myriad/figure/motion'
import type { MeropeActivity } from '@myriad/figure/performance'
import type { MeropeRigManifest, RigMotionPort } from '@myriad/figure/rig'
import type { MusicMotionSignal } from '@myriad/figure/singing'
import type { SpeechProsodyPlan } from '@myriad/figure/speech'
import type { FigureLightRequest } from './figureLight'
import { activityExpressionDriverPatch, Anime25DPlayer, idleSpeechDriverPatch, intersectionKeepsAnime25DVisible, realizeAnime25DBehaviorPlan, shouldAnimateAnime25D, speechArticulationDriverPatch, speechEnergyDriverPatch } from '@myriad/figure/anime25drig'
import { bindCharacterTouch } from '@myriad/figure/interaction'
import { clientDeltaToPoseCorrection, pickPoseCorrectionAtClient, poseCorrectionStageRect, projectPoseCorrectionToClient } from '@myriad/figure/workbench'
import {
  forwardRef,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
} from 'react'
import { isReducedAnimation, useAnimationLevel } from '../../../hooks/useAnimationLevel'
import { safeRandomUUID } from '../../../utils/uuid'
import { figureChannel } from '../figureChannel'
import { getProductionMotionRuntime } from '../motion/runtimeHost'
import { createTouchAppraisal } from '../presence/touchAppraisalHost'
import { figureLightOf } from './figureLight'

interface Props {
  activity: MeropeActivity
  manifest: MeropeRigManifest
  playback: Anime25DPlaybackDocument
  atlasUrl: string
  mood: number
  manualControl?: boolean
  touchEnabled?: boolean
  onPlaybackError?: (error: unknown) => void
  onPlaybackReady?: (capabilities: readonly string[]) => void
}

const GPU_RECOVERIES = 2

// 布局尺寸不含祖先 transform：入场缩放期间用 getBoundingClientRect 会量到缩小值，
// 而 transform 结束不触发 ResizeObserver，canvas 就一直缩在左上角。
function layoutBoxSize(el: HTMLElement): { width: number; height: number } {
  if (el.offsetWidth > 0 && el.offsetHeight > 0) {
    return { width: el.offsetWidth, height: el.offsetHeight }
  }
  const rect = el.getBoundingClientRect()
  return { width: rect.width, height: rect.height }
}

export interface Anime25DCharacterHandle
  extends RigMotionPort, Anime25DWorkbenchPort {}

const Anime25DCharacter = forwardRef<Anime25DCharacterHandle, Props>(
  (
    {
      activity,
      manifest,
      playback,
      atlasUrl,
      mood,
      manualControl = false,
      touchEnabled = false,
      onPlaybackError,
      onPlaybackReady,
    },
    ref,
  ) => {
    const canvasRef = useRef<HTMLCanvasElement>(null)
    const playerRef = useRef<Anime25DPlayer | null>(null)
    const posePreviewRef = useRef<{ playback: Anime25DPlaybackDocument; corrections: readonly PoseCorrection[] } | null>(null)
    const readyRef = useRef(false)
    const recoveriesRef = useRef(0)
    const [ready, setReady] = useState(false)
    const [gpuEpoch, setGpuEpoch] = useState(0)
    const wrapperRef = useRef<HTMLSpanElement>(null)
    // 「减少动画」档（light、exlight）不打光：光照每帧多一遍整帧处理和一张整帧拷贝。
    // 用哪种光由形象定，站点只在这一档把它关掉、回到正常档时原样还给它。
    const lightOff = isReducedAnimation(useAnimationLevel())
    const lightOffRef = useRef(lightOff)
    const figureLightRef = useRef<FigureLightRequest | null>(null)
    useEffect(() => {
      const canvas = canvasRef.current
      const player = playerRef.current
      if (!touchEnabled || manualControl || !ready || !canvas || !player) return
      const owner = safeRandomUUID()
      const source = getProductionMotionRuntime().touch
      const appraisal = createTouchAppraisal(owner, source)
      const cancelReaction = () => { appraisal.cancel(); source.release(owner) }
      const touch = bindCharacterTouch(canvas,
        (x, y) => player.hitTestTouch(x, y),
        (touch, now) => {
          source.notePresented(owner, player.getPresentedTouch(), now)
          source.update(owner, touch, now)
          if (source.current() || touch.phase === 'end' || touch.phase === 'cancel') {
            appraisal.observe(touch, source.version())
          }
        }, cancelReaction)
      // Signing in or out takes away who was touching her.
      window.addEventListener('auth-state-changed', touch.cancel)
      return () => {
        window.removeEventListener('auth-state-changed', touch.cancel)
        appraisal.dispose(); touch.unbind(); source.release(owner)
      }
    }, [touchEnabled, manualControl, ready, atlasUrl, playback, gpuEpoch])
    const activityRef = useRef(activity)
    const moodRef = useRef(mood)
    const speechActiveRef = useRef(false)
    const speechProsodyRef = useRef<SpeechProsodyPlan | null>(null)
    const singingActiveRef = useRef(false)
    const singingTrackRef = useRef<string | null>(null)
    const musicSignalRef = useRef<MusicMotionSignal | null>(null)
    const motionPolicyRef = useRef<MotionChannelPolicy | null>(null)
    const pendingSpeechTextRef = useRef<
      Array<{ text: string; locale?: string }>
    >([])
    const manualRef = useRef(manualControl)
    const bearingRef = useRef<RigBearing | null>(null)
    const scoreRef = useRef<ResolvedScore | null>(null)
    const standingScoreRef = useRef<ResolvedScore | null>(null)
    const behaviorPlanRef = useRef<BehaviorPlan | null>(null)
    const onPlaybackReadyRef = useRef(onPlaybackReady)
    onPlaybackReadyRef.current = onPlaybackReady
    const onPlaybackErrorRef = useRef(onPlaybackError)
    onPlaybackErrorRef.current = onPlaybackError
    manualRef.current = manualControl || manualRef.current
    // A workbench zoom onto the head renders at the zoomed resolution.
    const zoomRef = useRef(1)
    const playbackRef = useRef(playback)
    const manifestRef = useRef(manifest)
    playbackRef.current = playback
    manifestRef.current = manifest
    const atlasReadyRef = useRef(false)
    const syncAnimationRef = useRef<() => void>(() => {})
    const presentLiveRef = useRef<(next: boolean) => void>(() => {})
    const recoverGpuRef = useRef<() => boolean>(() => false)

    const applyDriver = (player: Anime25DPlayer) => {
      if (manualRef.current || manualControl) return
      const currentActivity = activityRef.current
      const policy = player.getMotionPolicy()
      const thinking = currentActivity === 'thinking'
      const expressionFree =
        policy.expression === 'idle' || policy.expression === 'mood'
      const mouthFree = policy.mouth === 'idle'
      // Mood/speech mouth writes are independent of the thinking preset.
      // Apply them first so a fresh player's auto-talk default cannot suppress
      // the initial thinking state before idle has released speech ownership.
      if (mouthFree) player.setTarget(idleSpeechDriverPatch(moodRef.current, speechActiveRef.current))
      player.setTarget({
        thinking,
        autoBlink: true,
        ...(expressionFree ? activityExpressionDriverPatch(thinking) : {}),
      })
      if (bearingRef.current) player.setBearing(bearingRef.current)
    }

    const enterManualControl = () => {
      if (manualRef.current) return
      manualRef.current = true
    }

    useImperativeHandle(ref, () => ({
      setBearing(bearing) {
        bearingRef.current = bearing
        playerRef.current?.setBearing(bearing)
      },
      setScore(score) {
        if (score?.standing) standingScoreRef.current = score
        else scoreRef.current = score
        playerRef.current?.setScore(score, performance.now())
      },
      setSpeechActive(active) {
        speechActiveRef.current = active
        playerRef.current?.setSpeechActive(active)
      },
      setSinging(active) {
        singingActiveRef.current = active
        playerRef.current?.setSinging(active)
      },
      setSingingTrack(trackId) {
        singingTrackRef.current = trackId
        playerRef.current?.setSingingTrack(trackId)
      },
      setMusicSignal(drive) {
        musicSignalRef.current = drive
        playerRef.current?.setMusicSignal(drive)
      },
      setAutoSpeech(active) {
        if (!active) playerRef.current?.clearSpeechText()
        playerRef.current?.setTarget({
          talking: active,
          jaw: 0,
          mouthWide: 0,
          mouthRound: 0,
          mouthNarrow: 0,
          mouthSeal: 0,
        })
      },
      setSpeechEnergy(energy) {
        playerRef.current?.setTarget(speechEnergyDriverPatch(energy))
      },
      setSpeechArticulation(articulation) {
        playerRef.current?.setTarget(
          speechArticulationDriverPatch(articulation),
        )
      },
      setSpeechProsody(prosody) {
        speechProsodyRef.current = prosody
        playerRef.current?.setSpeechProsody(prosody)
      },
      enqueueSpeechText(text, locale) {
        if (playerRef.current) {
          playerRef.current.enqueueSpeechText(text, locale)
        } else {
          pendingSpeechTextRef.current.push({ text, locale })
        }
      },
      playBehaviorPlan(plan) {
        const now = performance.now()
        const realization = realizeAnime25DBehaviorPlan(plan, now)
        playerRef.current?.setBehaviorMotionUnits(realization.units, now)
        behaviorPlanRef.current = plan
        return realization.reports
      },
      stopBehaviorPlan(planId) {
        if (planId && behaviorPlanRef.current?.id !== planId) return
        playerRef.current?.clearBehaviorMotionUnits()
        behaviorPlanRef.current = null
      },
      setDriver(partial) {
        enterManualControl()
        playerRef.current?.setTarget(partial)
      },
      previewPoseCorrections(corrections) {
        enterManualControl()
        posePreviewRef.current = corrections === null ? null : { playback: playbackRef.current, corrections: structuredClone(corrections) }
        playerRef.current?.previewPoseCorrections(corrections)
      },
      pickPoseCorrectionPoint(clientX, clientY) {
        const stage = playerRef.current?.poseStage()
        return stage ? pickPoseCorrectionAtClient(stage, clientX, clientY) : null
      },
      projectPoseCorrectionPatch(correction, patch) {
        const stage = playerRef.current?.poseStage()
        return stage ? projectPoseCorrectionToClient(stage, correction, patch) : null
      },
      poseCorrectionDelta(surface, dx, dy) {
        const stage = playerRef.current?.poseStage()
        return stage ? clientDeltaToPoseCorrection(stage, surface, dx, dy) : null
      },
      poseCorrectionStageRect() {
        const stage = playerRef.current?.poseStage()
        const canvas = stage && poseCorrectionStageRect(stage)
        const frame = wrapperRef.current?.getBoundingClientRect()
        if (!canvas || !frame) return null
        // A zoomed canvas overflows its frame; only the part on show counts.
        const left = Math.max(canvas.left, frame.left)
        const top = Math.max(canvas.top, frame.top)
        const right = Math.min(canvas.right, frame.right)
        const bottom = Math.min(canvas.bottom, frame.bottom)
        return right > left && bottom > top ? new DOMRect(left, top, right - left, bottom - top) : null
      },
      zoomPoseCorrectionHead(on) {
        const canvas = canvasRef.current
        const wrapper = wrapperRef.current
        if (!canvas || !wrapper) return
        const { head } = playbackRef.current.shellProfile
        const { width, height } = playbackRef.current.pixelCanvas
        // Enough to put the head at about half the stage's height.
        const scale = Math.min(4, Math.max(1, 0.55 / (2 * head.radiusY / height)))
        const zoom = on && scale >= 1.2 ? scale : 1
        if (zoom !== zoomRef.current) {
          zoomRef.current = zoom
          const box = layoutBoxSize(wrapper)
          playerRef.current?.resize(box.width, box.height, (window.devicePixelRatio || 1) * zoom)
        }
        if (zoom === 1) {
          canvas.style.transform = ''
          canvas.style.transformOrigin = ''
          return
        }
        // The head's centre moves to the middle of the stage, a little high.
        const x = (0.5 - zoom * head.centerX / width) * 100
        const y = (0.45 - zoom * head.centerY / height) * 100
        canvas.style.transition = 'transform 0.25s ease'
        canvas.style.transformOrigin = '0 0'
        canvas.style.transform = `translate(${x.toFixed(2)}%, ${y.toFixed(2)}%) scale(${zoom.toFixed(3)})`
      },
      replaceDriver(driver) {
        enterManualControl()
        playerRef.current?.replaceTarget(driver)
      },
      playFace(face, shift, via) {
        playerRef.current?.playFace(face, shift, via)
      },
      blinkNow() {
        playerRef.current?.blinkNow()
      },
      debugSnapshot() {
        return playerRef.current?.debugSnapshot() ?? null
      },
      setMotionPolicy(policy) {
        motionPolicyRef.current = policy
        playerRef.current?.setMotionPolicy(policy)
      },
      setMood(nextMood, nextActivity) {
        moodRef.current = nextMood
        activityRef.current = nextActivity
        if (playerRef.current) applyDriver(playerRef.current)
      },
    }))

    useEffect(() => {
      const recoverGpu = () => {
        if (recoveriesRef.current >= GPU_RECOVERIES) return false
        recoveriesRef.current += 1
        setGpuEpoch((epoch) => epoch + 1)
        return true
      }
      recoverGpuRef.current = recoverGpu
      const canvas = canvasRef.current
      const wrapper = wrapperRef.current
      if (!canvas || !wrapper) return undefined
      atlasReadyRef.current = false
      let player: Anime25DPlayer
      try {
        player = new Anime25DPlayer(
          canvas,
          playbackRef.current,
          manifestRef.current,
          figureChannel.trace,
        )
      } catch (error) {
        readyRef.current = false
        setReady(false)
        if (!recoverGpu()) onPlaybackErrorRef.current?.(error)
        return undefined
      }
      playerRef.current = player
      // 形象构造时就定好了光（闭源从第一帧起打光，公开版不打）；记下来，关了之后好还原。
      figureLightRef.current = figureLightOf(player.light())
      if (lightOffRef.current) player.setLight(null, { immediate: true })
      player.setSpeechActive(speechActiveRef.current)
      player.setSpeechProsody(speechProsodyRef.current)
      player.setSinging(singingActiveRef.current)
      player.setSingingTrack(singingTrackRef.current)
      player.setMusicSignal(musicSignalRef.current)
      if (motionPolicyRef.current)
        player.setMotionPolicy(motionPolicyRef.current)
      for (const chunk of pendingSpeechTextRef.current) {
        player.enqueueSpeechText(chunk.text, chunk.locale)
      }
      pendingSpeechTextRef.current = []
      player.setBearing(bearingRef.current)
      player.setScore(standingScoreRef.current, performance.now())
      player.setScore(scoreRef.current, performance.now())
      if (behaviorPlanRef.current) {
        const now = performance.now()
        const realization = realizeAnime25DBehaviorPlan(
          behaviorPlanRef.current,
          now,
        )
        player.setBehaviorMotionUnits(realization.units, now)
      }
      applyDriver(player)
      let frame = 0
      let last = performance.now()
      let cancelled = false
      let pageVisible = document.visibilityState !== 'hidden'
      let inViewport = true
      const onPointerMove = (event: PointerEvent) => {
        const bounds = canvas.getBoundingClientRect()
        if (bounds.width <= 0 || bounds.height <= 0) return
        player.setMouse(
          ((event.clientX - bounds.left) / bounds.width) * 2 - 1,
          ((event.clientY - bounds.top) / bounds.height) * 2 - 1,
          true,
        )
      }
      const onPointerLeave = () => {
        player.setMouse(0, 0, false)
      }
      canvas.addEventListener('pointermove', onPointerMove)
      canvas.addEventListener('pointerleave', onPointerLeave)
      const resize = () => {
        const { width, height } = layoutBoxSize(wrapper)
        player.resize(width, height, (window.devicePixelRatio || 1) * zoomRef.current)
      }
      const presentLive = (next: boolean) => {
        if (cancelled || readyRef.current === next) return
        readyRef.current = next
        setReady(next)
        if (next) onPlaybackReadyRef.current?.(player.getMotionCapabilities())
      }
      presentLiveRef.current = presentLive
      const tick = (now: number) => {
        frame = 0
        if (cancelled || !atlasReadyRef.current || !pageVisible || !inViewport)
          return
        player.tick((now - last) / 1000)
        last = now
        frame = window.requestAnimationFrame(tick)
      }
      const syncAnimation = () => {
        const shouldRun = shouldAnimateAnime25D({
          atlasReady: atlasReadyRef.current,
          pageVisible,
          inViewport,
          cancelled,
        })
        if (!shouldRun) {
          if (frame !== 0) window.cancelAnimationFrame(frame)
          frame = 0
          return
        }
        if (!readyRef.current) {
          player.tick(1 / 60)
          presentLive(true)
        }
        if (frame !== 0) return
        last = performance.now()
        frame = window.requestAnimationFrame(tick)
      }
      syncAnimationRef.current = syncAnimation
      const onVisibilityChange = () => {
        pageVisible = document.visibilityState !== 'hidden'
        syncAnimation()
      }
      const observer = new ResizeObserver(resize)
      observer.observe(wrapper)
      const viewportObserver =
        typeof IntersectionObserver === 'undefined'
          ? null
          : new IntersectionObserver((entries) => {
              inViewport = entries.some((entry) =>
                intersectionKeepsAnime25DVisible(entry),
              )
              syncAnimation()
            })
      viewportObserver?.observe(wrapper)
      const onContextLost = (event: Event) => {
        event.preventDefault()
        if (cancelled) return
        if (!recoverGpu()) onPlaybackErrorRef.current?.(event)
      }
      canvas.addEventListener('webglcontextlost', onContextLost)
      document.addEventListener('visibilitychange', onVisibilityChange)
      resize()
      return () => {
        cancelled = true
        window.cancelAnimationFrame(frame)
        observer.disconnect()
        viewportObserver?.disconnect()
        document.removeEventListener('visibilitychange', onVisibilityChange)
        canvas.removeEventListener('webglcontextlost', onContextLost)
        canvas.removeEventListener('pointermove', onPointerMove)
        canvas.removeEventListener('pointerleave', onPointerLeave)
        player.dispose()
        playerRef.current = null
        readyRef.current = false
        setReady(false)
      }
    }, [gpuEpoch])

    useEffect(() => {
      lightOffRef.current = lightOff
      const player = playerRef.current
      const figureLight = figureLightRef.current
      if (!player || !figureLight) return
      player.setLight(lightOff ? null : figureLight, { immediate: true })
    }, [lightOff])

    useEffect(() => {
      const player = playerRef.current
      const wrapper = wrapperRef.current
      if (!player) return undefined
      let cancelled = false
      void player
        .replaceLivePackage(playback, manifest, atlasUrl)
        .then(() => {
          if (cancelled) return
          atlasReadyRef.current = true
          const preview = posePreviewRef.current
          if (preview?.playback === playback) player.previewPoseCorrections(preview.corrections)
          else posePreviewRef.current = null
          recoveriesRef.current = 0
          if (wrapper) {
            const { width, height } = layoutBoxSize(wrapper)
            player.resize(width, height, (window.devicePixelRatio || 1) * zoomRef.current)
          }
          const wasReady = readyRef.current
          syncAnimationRef.current()
          // An outfit replacement retains the player and its visible readiness,
          // but its executable body capabilities may have changed.
          if (wasReady) onPlaybackReadyRef.current?.(player.getMotionCapabilities())
        })
        .catch((error: unknown) => {
          if (cancelled) return
          if (error instanceof Error && error.name === 'AbortError') return
          if (atlasReadyRef.current) return
          presentLiveRef.current(false)
          if (!recoverGpuRef.current()) onPlaybackErrorRef.current?.(error)
        })
      return () => {
        cancelled = true
      }
    }, [atlasUrl, gpuEpoch, manifest, playback])

    return (
      <span
        ref={wrapperRef}
        className={ready ? 'merope-rig is-ready' : 'merope-rig'}
        data-rig-quality="layered-2d"
        data-runtime="Anime2.5DRig"
      >
        <canvas
          key={gpuEpoch}
          ref={canvasRef}
          aria-hidden
          style={{ touchAction: touchEnabled ? 'none' : undefined }}
        />
      </span>
    )
  },
)

export default Anime25DCharacter
