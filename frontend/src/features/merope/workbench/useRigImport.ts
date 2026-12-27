import type { RigPreviewRetry } from '../assets/compiler'
import type {
  RigAssetCompileEvent,
  RigAssetPreflight,
} from '../assets/pipeline'
import type { TurnArchiveUse, TurnKeyformsAsked, TurnKeyformsBeside, TurnKeyformsStatus } from '../turnKeyformsApi'
import { useEffect, useRef, useState } from 'react'
import { generationFailureMessage } from '../../../components/agent/onboarding/generationError'
import { useI18n } from '../../../contexts/I18nContext'
import { showStickyToast } from '../../../utils/toastManager'
import { userFacingError } from '../../../utils/userFacingError'
import { rigPreviewRetryOf } from '../assets/compiler'
import { cancelTurnKeyforms, isTurnKeyformsCancelled, isTurnKeyformsLost } from '../turnKeyformsApi'
import { useEndedJob } from './endedJob'
import { useFollowedSplit } from './followedSplit'
import { ownDrawings } from './optionalDrawing'
import { besideOfPickedUp } from './pickedUpSplit'

export type RigImportStepState = Partial<
  Record<RigAssetCompileEvent['stage'], RigAssetCompileEvent['status']>
>

/**
 * How a split shown here stands apart from its progress: `cancelling`, a
 * cancel asked and the job stopping; `cancelFailed`, the cancel did not get
 * through and the job runs on; `finishedFirst`, it had finished before the
 * cancel reached it, so its result goes on to the preflight; `cancelled`;
 * `lost`, the server no longer has the job (interrupted by a restart, or its
 * result gone) and nothing else was started; `following`, the start was
 * answered with the portrait's job running with other choices, which is
 * shown instead (`useFollowedSplit`); `followedResult`, its result in the
 * preflight, told with how it was made and what goes in (`followedMadeWith`)
 * while the boxes are the user's own again, until it is let go (kept by
 * `useFollowedSplit` alone, never by the notice state here); `followedFailed`, `followedCancelled` (by
 * whoever started it) and `followedLost`, how that job ended, the user's own
 * choices back on the boxes.
 */
export type RigSplitNotice = 'cancelling' | 'cancelFailed' | 'finishedFirst' | 'cancelled' | 'lost' | 'following' | 'followedResult' | 'followedFailed' | 'followedCancelled' | 'followedLost'

export interface RigImportSummary {
  partCount: number
  score: number
  activated: boolean
}

/**
 * The plain rig: an uploaded PSD, its turn worked out from the front drawing
 * (11°). The enhanced one is split by See-through and adds what is
 * generated: turn keys fitted to four turned drawings (about 30°), for a
 * standing figure its body's turn and weight shift, for the bust the
 * AI-redrawn expressions; each can be chosen on its own.
 */
export type RigMode = 'plain' | 'enhanced'

/** What a standing figure's enhancement keys: its head's turn, its body's turn and weight shift. */
export interface EnhanceParts {
  head: boolean
  body: boolean
}

export interface RigImportSource {
  sourceMasterAssetId: string
  sourceGenerationFingerprint?: string
  seeThroughTokenConfigured: boolean
  onSaveSeeThroughToken: (token: string) => Promise<void>
  /**
   * Splits the portrait with turn keys; with `fromArchive`, uses that kept job
   * instead (fitted again, or as it was). A standing figure keys the `parts` chosen.
   * `beside` (what goes on the result with the keys) is kept by the job for a
   * page that picks it up.
   */
  onDecomposeRigPsd: (
    onStatus: (status: TurnKeyformsStatus) => void,
    signal: AbortSignal,
    fromArchive?: TurnArchiveUse,
    parts?: EnhanceParts,
    beside?: TurnKeyformsBeside,
  ) => Promise<File>
  /**
   * The split the server has for this portrait with no page of this one's
   * making (it was reloaded, or opened in another tab; or the split ended
   * with no page there), picked up: its file once done, or null when there
   * is none. A failure no page was told is thrown.
   */
  onResumeRigPsd?: (
    onStatus: (status: TurnKeyformsStatus) => void,
    signal: AbortSignal,
  ) => Promise<File | null>
  /** Splits the portrait once without keys: the base the bust's redrawn expressions go on when its turn is not keyed. */
  onDecomposePlainPsd?: (
    signal: AbortSignal,
    onStatus: (status: TurnKeyformsStatus) => void,
    beside?: TurnKeyformsBeside,
  ) => Promise<File>
  /** A standing figure: its body's turn and weight shift can be keyed beside its head. */
  bodyKeysOffered?: boolean
  onPreflightRigPsd: (
    file: File,
    onStage: (event: RigAssetCompileEvent) => void,
    signal?: AbortSignal,
    options?: { aiExpressions?: boolean; armVariants?: boolean; redrawOwnFace?: readonly string[]; makeFiner?: boolean },
  ) => Promise<RigAssetPreflight>
  onCommitRigPsd: (
    preflight: RigAssetPreflight,
    onStage: (event: RigAssetCompileEvent) => void,
  ) => Promise<{ partCount: number; score: number }>
  /** Draws the expressions with the image model when the portrait has none (all anew with `again`); absent where they are not offered (full body). */
  onGenerateAiExpressions?: (again?: boolean) => Promise<void>
  /** Whether redrawn expressions exist for the current portrait already. */
  aiExpressionsReady?: boolean
  /** Expressions being drawn on the server, begun before a reload or in another tab. */
  aiExpressionsDrawing?: boolean
  /** Resolves once the server draws none of the expressions any more. */
  awaitAiExpressions?: () => Promise<void>
  /** Draws the gesture arms the portrait lacks (all again with `again`); absent where they are not offered (full body). */
  onGenerateArmVariants?: (again?: boolean) => Promise<void>
  /** How many gesture arms the current portrait has already. */
  armVariantsReady?: number
  /** Gesture arms being drawn on the server, begun before a reload or in another tab. */
  armVariantsDrawing?: boolean
  /** Resolves once the server draws none of the gesture arms any more. */
  awaitArmVariants?: () => Promise<void>
}

/**
 * A PSD's way into the rig: split remotely or uploaded, preflighted, then
 * committed. The state outlives tab switches, so it lives above the panel.
 */
export function useRigImport({
  sourceMasterAssetId,
  sourceGenerationFingerprint,
  seeThroughTokenConfigured,
  onSaveSeeThroughToken,
  onDecomposeRigPsd,
  onResumeRigPsd,
  onDecomposePlainPsd,
  bodyKeysOffered = false,
  onPreflightRigPsd,
  onCommitRigPsd,
  onGenerateAiExpressions,
  aiExpressionsReady = false,
  aiExpressionsDrawing = false,
  awaitAiExpressions,
  onGenerateArmVariants,
  armVariantsReady = 0,
  armVariantsDrawing = false,
  awaitArmVariants,
}: RigImportSource) {
  const { t } = useI18n()
  const labels = t.merope
  const seeThroughErrors = {
    see_through_token_required: labels.motionSeeThroughTokenRequired,
    see_through_busy: labels.motionSeeThroughBusy,
    see_through_auth_failed: labels.motionSeeThroughAuthFailed,
    see_through_quota_unavailable: labels.motionSeeThroughQuota,
    see_through_timeout: labels.motionSeeThroughTimeout,
    see_through_upstream_failed: labels.motionSeeThroughUpstream,
    see_through_invalid_input: labels.motionSeeThroughUpstream,
    see_through_space_waking: t.errors.byCode.see_through_space_waking,
    see_through_space_unavailable: t.errors.byCode.see_through_space_unavailable,
  }
  const [stage, setStage] = useState<RigAssetCompileEvent | null>(null)
  // Where a decomposition with keyed turns stands, while it runs.
  const [decomposeStatus, setDecomposeStatus] = useState<TurnKeyformsStatus | null>(null)
  const [splitNotice, setSplitNotice] = useState<RigSplitNotice | null>(null)
  // A cancel was asked of the split running now.
  const cancelAskedRef = useRef(false)
  // The job whose progress shows while it runs on the server: what a cancel goes to, read when the cancel is pressed.
  const liveJobRef = useRef<string | null>(null)
  // The end without a result shown until it is dismissed or another job starts.
  const endedJob = useEndedJob(() => { setSplitNotice(null); clearError() })
  const showStatus = (status: TurnKeyformsStatus) => {
    const running = status.stage !== 'done' && status.stage !== 'failed'
    liveJobRef.current = running ? status.jobId : null
    endedJob.shown(status)
    // A cancel asked elsewhere (another tab, before a reload) shows as stopping here too.
    if (running && status.cancelRequested && !cancelAskedRef.current) {
      cancelAskedRef.current = true
      setSplitNotice('cancelling')
    }
    setDecomposeStatus(status)
  }
  // The kept job the split shown last used, for starting it again.
  const [lastFromArchive, setLastFromArchive] = useState<TurnArchiveUse | undefined>(undefined)
  const [steps, setSteps] = useState<RigImportStepState>({})
  const [result, setResult] = useState<RigImportSummary | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [preflight, setPreflight] = useState<RigAssetPreflight | null>(null)
  const [tokenDraft, setTokenDraft] = useState('')
  const [tokenError, setTokenError] = useState<string | undefined>()
  const [operation, setOperation] = useState<
    'decompose' | 'manual' | 'commit' | null
  >(null)
  const importing = operation !== null
  const [aiExpressionsBusy, setAiExpressionsBusy] = useState(false)
  // A resumed split reads it once the expressions drawn meanwhile are in.
  const aiExpressionsReadyRef = useRef(aiExpressionsReady)
  aiExpressionsReadyRef.current = aiExpressionsReady
  const [aiExpressionsError, setAiExpressionsError] = useState<string | null>(
    null,
  )
  const [armVariantsBusy, setArmVariantsBusy] = useState(false)
  const [armVariantsError, setArmVariantsError] = useState<string | null>(null)
  const [mode, setMode] = useState<RigMode>('plain')
  // What the enhanced rig adds. All of it unless a box says otherwise, and each only where it is
  // offered (the body's keys, the expressions, the gestures), which is read as it is used: they are
  // not offered yet while the portrait loads, and a choice begun from that would stay off.
  const [enhanceTurn, setEnhanceTurn] = useState(true)
  const [enhanceBody, setEnhanceBody] = useState(true)
  const [enhanceExpressions, setEnhanceExpressions] = useState(true)
  const expressionsOffered = Boolean(onGenerateAiExpressions)
  const [enhanceArms, setEnhanceArms] = useState(true)
  const armsOffered = Boolean(onGenerateArmVariants)
  /** What no box shows is always made: a picked-up job asked for less, and with no box to turn it on again it would stay off. */
  const allButBoxes = () => [setEnhanceTurn, setEnhanceBody, setEnhanceExpressions].forEach((set) => set(true))
  // A start answered with the portrait's job running with other choices: the user's own choices kept apart.
  const followedSplit = useFollowedSplit({ setTurn: setEnhanceTurn, setBody: setEnhanceBody,
    setExpressions: setEnhanceExpressions, setArms: setEnhanceArms, setFromArchive: setLastFromArchive })
  const enhanceParts: EnhanceParts = { head: enhanceTurn, body: bodyKeysOffered && enhanceBody }
  const enhanceChosen = enhanceParts.head || enhanceParts.body || (expressionsOffered && enhanceExpressions) || (armsOffered && enhanceArms)
  // The PSD last preflighted here, and whether with the redrawn expressions
  // and the gesture arms, so fresh ones can be tried on it at once.
  const lastRigPsdRef = useRef<File | null>(null)
  const lastWithExpressionsRef = useRef(false)
  const lastWithArmsRef = useRef(false)
  const importAbortRef = useRef<AbortController | null>(null)
  // The preview to send again: what the Worker made is kept when only that request failed.
  const previewRetryRef = useRef<RigPreviewRetry | null>(null)
  const [previewRetryable, setPreviewRetryable] = useState(false)
  const failRigImport = (message: string, reason?: unknown) => {
    setError(message)
    previewRetryRef.current = rigPreviewRetryOf(reason) ?? null
    setPreviewRetryable(previewRetryRef.current !== null)
    showStickyToast({
      message,
      type: 'error',
      replaceKey: 'merope-rig-import',
    })
  }
  const clearError = () => {
    setError(null)
    previewRetryRef.current = null
    setPreviewRetryable(false)
  }

  useEffect(() => {
    importAbortRef.current?.abort()
    importAbortRef.current = null
    // Another portrait: a job followed for the last one is let go, the user's own choices back.
    followedSplit.release()
    allButBoxes()
    setOperation(null)
    setPreflight(null)
    setStage(null)
    setSteps({})
    setResult(null)
    setSplitNotice(null)
    endedJob.clear()
    clearError()
    return () => { importAbortRef.current?.abort() }
  }, [sourceGenerationFingerprint, sourceMasterAssetId])

  const saveToken = async (token: string) => {
    if (!token || token.includes('•') || token.includes('*')) return
    setTokenError(undefined)
    try {
      await onSaveSeeThroughToken(token)
      setTokenDraft('')
    } catch (reason) {
      setTokenError(
        userFacingError(
          generationFailureMessage(
            reason,
            labels.motionSeeThroughTokenFailed,
            labels.motionSeeThroughTimeout,
          ),
          labels.motionSeeThroughTokenFailed,
        ),
      )
      throw reason
    }
  }

  const editToken = (value: string) => {
    setTokenDraft(value)
    setTokenError(undefined)
  }

  const recordStage = (event: RigAssetCompileEvent) => {
    setStage(event)
    setSteps((current) => ({
      ...current,
      [event.stage]: event.status,
    }))
  }

  /**
   * Runs a preflight as the operation that can be cancelled: a PSD's from its
   * start, or only its failed preview again. A preview sent again keeps what
   * the Worker made until it has an answer, so cancelling it loses nothing.
   */
  const runPreflight = async (
    start: (onStage: (event: RigAssetCompileEvent) => void, signal: AbortSignal) => Promise<RigAssetPreflight>,
    fromStart: boolean,
  ) => {
    const controller = new AbortController()
    importAbortRef.current = controller
    setOperation('manual')
    if (fromStart) {
      setStage(null)
      setSteps({})
      clearError()
    }
    setResult(null)
    try {
      const imported = await start(
        (event) => {
          if (!controller.signal.aborted) recordStage(event)
        },
        controller.signal,
      )
      controller.signal.throwIfAborted()
      clearError()
      setPreflight(imported)
      setResult({
        partCount: imported.partCount,
        score: imported.report.score,
        activated: false,
      })
    } catch (reason) {
      if (controller.signal.aborted) return
      failRigImport(
        userFacingError(
          generationFailureMessage(
            reason,
            labels.rigImportFailed,
            labels.motionSeeThroughTimeout,
            seeThroughErrors,
          ),
          labels.rigImportFailed,
        ),
        reason,
      )
    } finally {
      if (importAbortRef.current === controller && !controller.signal.aborted) {
        importAbortRef.current = null
        setOperation(null)
      }
    }
  }

  const preflightPsd = async (file: File, aiExpressions = false, armVariants = false, redrawOwnFace?: readonly string[]) => {
    if (importing || !sourceMasterAssetId) return
    followedSplit.release()
    lastRigPsdRef.current = file
    lastWithExpressionsRef.current = aiExpressions
    lastWithArmsRef.current = armVariants
    // That a drawing failed is said beside the preflight that asked for it, not beside one that did not.
    if (!aiExpressions) setAiExpressionsError(null)
    if (!armVariants) setArmVariantsError(null)
    await runPreflight((onStage, signal) => onPreflightRigPsd(file, onStage, signal, { aiExpressions, armVariants, redrawOwnFace }), true)
  }

  /** Preflights the last PSD once more with these drawings of her own eyes and mouth made anew: paid for again. */
  const redrawOwnFace = async (drawings: readonly string[]) =>
    lastRigPsdRef.current && preflightPsd(lastRigPsdRef.current, lastWithExpressionsRef.current, lastWithArmsRef.current, drawings)

  /** Sends a failed preview again with what the Worker already made: the PSD is not read and packed a second time. */
  const retryPreview = async () => {
    const retry = previewRetryRef.current
    if (importing || !retry) return
    await runPreflight(retry, false)
  }

  /**
   * Preflights what a split or a kept job made, with the redrawn expressions and gesture arms when they were chosen.
   * The portrait may be enlarged for the head on the Space (`makeFiner`), which an uploaded PSD never has it do. The
   * server does that only for one its records say went there before: a kept job may have been uploaded.
   */
  const preflightSplit = async (file: File, expressions: boolean, arms: boolean, controller: AbortController) => {
    setDecomposeStatus(null)
    controller.signal.throwIfAborted()
    lastRigPsdRef.current = file
    lastWithExpressionsRef.current = expressions
    lastWithArmsRef.current = arms
    const imported = await onPreflightRigPsd(file,
      (event) => {
        if (!controller.signal.aborted) recordStage(event)
      },
      controller.signal,
      { aiExpressions: expressions, armVariants: arms, makeFiner: true },
    )
    controller.signal.throwIfAborted()
    setPreflight(imported)
    setResult({
      partCount: imported.partCount,
      score: imported.report.score,
      activated: false,
    })
  }

  /** A split that ended without its result: cancelled or lost are said beside its progress, any other failure is an error. */
  const endSplit = (reason: unknown, followedEnd?: RigSplitNotice) => {
    liveJobRef.current = null
    setDecomposeStatus(null)
    endedJob.end()
    if (followedEnd) {
      setSplitNotice(followedEnd)
      if (followedEnd === 'followedFailed') failSplit(reason)
      return
    }
    if (isTurnKeyformsCancelled(reason)) {
      setSplitNotice('cancelled')
      return
    }
    if (isTurnKeyformsLost(reason)) {
      setSplitNotice('lost')
      return
    }
    setSplitNotice(null)
    failSplit(reason)
  }

  /** A split's result came back: one a cancel was asked of had finished first; a cancel that did not get through no longer matters. */
  const splitReturned = () => {
    liveJobRef.current = null
    if (cancelAskedRef.current) setSplitNotice('finishedFirst')
    else setSplitNotice((now) => (now === 'cancelFailed' ? null : now))
  }

  const failSplit = (reason: unknown) => {
    failRigImport(
      userFacingError(
        generationFailureMessage(
          reason,
          labels.motionSeeThroughUpstream,
          labels.motionSeeThroughTimeout,
          seeThroughErrors,
        ),
        labels.motionSeeThroughUpstream,
      ),
      reason,
    )
  }

  // A split the server has for this portrait that this page did not start
  // (still running, or ended with no page there) shows its progress again and
  // is preflighted when done, as if it had been started here; one that failed
  // shows why. It never redraws expressions, it only uses ones already made.
  // What it was asked for is the job's to say: the boxes take it, and so does
  // what its result is preflighted with.
  useEffect(() => {
    if (!onResumeRigPsd || !sourceMasterAssetId) return
    const controller = new AbortController()
    let picked = false
    let asked: TurnKeyformsAsked | undefined
    const pick = () => {
      if (picked || controller.signal.aborted) return
      picked = true
      importAbortRef.current = controller
      cancelAskedRef.current = false
      setSplitNotice(null)
      setMode('enhanced')
      setOperation('decompose')
      if (asked) followedSplit.show(asked)
      else setLastFromArchive(undefined)
    }
    void (async () => {
      try {
        const file = await onResumeRigPsd((status) => {
          if (controller.signal.aborted) return
          asked = status.asked ?? asked
          pick()
          showStatus(status)
        }, controller.signal)
        if (!file || controller.signal.aborted) return
        pick()
        splitReturned()
        // Expressions and gesture arms still being drawn (begun before the reload) go in once done.
        await Promise.all([awaitAiExpressions?.(), awaitArmVariants?.()])
        if (controller.signal.aborted) return
        const beside = besideOfPickedUp(asked, { expressions: enhanceExpressions, arms: enhanceArms })
        await preflightSplit(file, expressionsOffered && beside.expressions && aiExpressionsReadyRef.current, armsOffered && beside.arms, controller)
      } catch (reason) {
        if (controller.signal.aborted || !picked) return
        endSplit(reason)
      } finally {
        if (picked && importAbortRef.current === controller && !controller.signal.aborted) {
          importAbortRef.current = null
          allButBoxes()
          setOperation(null)
        }
      }
    })()
    // Asked once per portrait: the callbacks are new each render.
    return () => controller.abort()
  }, [sourceGenerationFingerprint, sourceMasterAssetId])

  /**
   * Splits the portrait and preflights it, enhanced: fits the keys chosen (or
   * refits a kept job) and redraws the expressions as chosen, the two at
   * once, then uses what was made. Only the expressions: one plain split. A
   * kept job used again draws nothing, as its buttons say: it goes in with the
   * drawings the portrait has, any still being drawn (asked for before) included.
   */
  const decomposePsd = async (fromArchive?: TurnArchiveUse, released = followedSplit.release()) => {
    // A followed job's choices on the boxes are not the user's: a start is pressed with their own.
    const chosen = released ?? { turn: enhanceTurn, body: enhanceBody, expressions: enhanceExpressions, arms: enhanceArms }
    // A kept job loaded as it was needs nothing of the Space.
    if (importing || !sourceMasterAssetId || (!seeThroughTokenConfigured && fromArchive?.refit !== false)) {
      return
    }
    const enhanced = mode === 'enhanced' || fromArchive !== undefined
    const turn = enhanced && (chosen.turn || fromArchive !== undefined)
    const body = enhanced && bodyKeysOffered && chosen.body && fromArchive === undefined
    const expressions = enhanced && expressionsOffered && chosen.expressions
    const arms = enhanced && armsOffered && chosen.arms
    if (!enhanced || (!turn && !body && !expressions && !arms)) return
    const controller = new AbortController()
    importAbortRef.current = controller
    setLastFromArchive(fromArchive)
    followedSplit.pressed({ ...chosen, fromArchive })
    cancelAskedRef.current = false
    liveJobRef.current = null
    endedJob.clear()
    setSplitNotice(null)
    setOperation('decompose')
    setDecomposeStatus(null)
    setStage(null)
    setSteps({})
    setResult(null)
    clearError()
    const beside = { expressions, arms }
    // The portrait's job running with other choices, followed instead of this start: what it was asked.
    const followed: { yes: boolean; asked?: TurnKeyformsAsked; returned?: boolean } = { yes: false }
    // The page's own paid drawings begin once the start is answered with a job of this page's own
    // (its first status): a start that follows another job draws nothing it would leave out.
    let drawings: Promise<unknown> | null = null
    const beginDrawings = () => {
      if (drawings || followed.yes || fromArchive) return
      // Redrawn once per portrait (kept ones used as they are), and only the gestures the portrait
      // lacks. One that could not be drawn does not throw the split away: the page says it failed.
      drawings = ownDrawings(
        expressions && !aiExpressionsReady ? () => onGenerateAiExpressions?.() : null,
        arms ? () => onGenerateArmVariants?.() : null,
        { expressions: setAiExpressionsError, arms: setArmVariantsError },
        {
          expressions: (reason) => userFacingError(reason, labels.aiExpressionsFailed),
          arms: (reason) => userFacingError(reason, labels.armVariantsFailed),
        },
      )
    }
    const onStatus = (status: TurnKeyformsStatus) => {
      if (controller.signal.aborted) return
      if (status.followedInstead) {
        if (!followed.yes) setSplitNotice((now) => now ?? 'following')
        followed.yes = true
        followed.asked = status.asked ?? followed.asked
        // The boxes show what is being made, as for a split picked up after a reload.
        followedSplit.follow(status.asked)
      } else if (status.stage !== 'failed') {
        // A job of this page's own that has not failed: its drawings begin.
        beginDrawings()
      }
      showStatus(status)
    }
    try {
      const file = await (turn || body || !onDecomposePlainPsd
        ? onDecomposeRigPsd(onStatus, controller.signal, fromArchive, { head: turn, body }, beside)
        : onDecomposePlainPsd(controller.signal, onStatus, beside))
      followed.returned = true
      beginDrawings()
      await (fromArchive ? Promise.all([awaitAiExpressions?.(), awaitArmVariants?.()]) : drawings)
      splitReturned()
      // A followed job's result goes in as it was made: with the drawings it was
      // asked to carry, the expressions only once there are some (drawn before).
      const made = followed.yes ? besideOfPickedUp(followed.asked, beside) : null
      const withExpressions = made ? expressionsOffered && made.expressions && aiExpressionsReadyRef.current : expressions && (!fromArchive || aiExpressionsReadyRef.current)
      const withArms = made ? armsOffered && made.arms : arms
      // Its result is in: the boxes say what Start sends next, the notice how it was made and what goes in.
      const told = followed.yes && !cancelAskedRef.current
      if (followed.yes) followedSplit.returned(told ? { asked: followed.asked, expressions: withExpressions, arms: withArms } : null)
      if (told) setSplitNotice(null)
      await preflightSplit(file, withExpressions, withArms, controller)
    } catch (reason) {
      if (controller.signal.aborted) return
      // A followed job's end is told as the job this page followed; once it returned, a failure is the
      // preflight's. Either way the user's choices are back on the boxes.
      endSplit(reason, followedSplit.ended(reason, cancelAskedRef.current, followed.yes && !followed.returned))
    } finally {
      if (importAbortRef.current === controller && !controller.signal.aborted) {
        importAbortRef.current = null
        setOperation(null)
      }
    }
  }

  /**
   * Asks the server to cancel the split whose progress is shown. The split's
   * own poll reads how it ended; only a cancel that did not get through, or
   * that found the job already finished, is said here. The job is the one
   * running when the cancel is confirmed: a split that ended while the
   * confirmation was open is left as it ended.
   */
  const cancelSplit = async () => {
    const jobId = liveJobRef.current
    if (!jobId || cancelAskedRef.current) return
    cancelAskedRef.current = true
    setSplitNotice('cancelling')
    try {
      const { outcome } = await cancelTurnKeyforms(jobId)
      if (outcome === 'finished') setSplitNotice((now) => (now === 'cancelling' ? 'finishedFirst' : now))
    } catch {
      cancelAskedRef.current = false
      // A split whose poll read its end meanwhile says that end instead.
      setSplitNotice((now) => (now === 'cancelling' ? 'cancelFailed' : now))
    }
  }

  /**
   * Starts anew, with the boxes as they show and the kept job it used, a
   * split the server lost.
   * Only a press does: a lost split is never started again on its own.
   */
  const retrySplit = () => {
    const own = followedSplit.release()
    return decomposePsd(own ? own.fromArchive : lastFromArchive, own)
  }

  /** Stop a preflight, an upload's or a split's; the PSD stays unimported. */
  const cancelPreflight = () => {
    // A followed job's result let go: the boxes are the user's own again.
    followedSplit.release()
    allButBoxes()
    importAbortRef.current?.abort()
    importAbortRef.current = null
    setOperation(null)
    setStage(null)
    // A preview being sent again when cancelled is back where it failed, still there to send.
    if (previewRetryRef.current) setSteps((current) => ({ ...current, 'compile-preview': 'failed' }))
    else setSteps({})
  }

  const generateAiExpressions = async () => {
    if (aiExpressionsBusy || !onGenerateAiExpressions) return
    setAiExpressionsBusy(true)
    setAiExpressionsError(null)
    try {
      await onGenerateAiExpressions(true)
      // Tried at once on the PSD last preflighted with expressions.
      if (lastRigPsdRef.current && lastWithExpressionsRef.current && !importing) void preflightPsd(lastRigPsdRef.current, true, lastWithArmsRef.current)
    } catch (reason) {
      setAiExpressionsError(userFacingError(reason, labels.aiExpressionsFailed))
    } finally {
      setAiExpressionsBusy(false)
    }
  }

  const generateArmVariants = async () => {
    if (armVariantsBusy || !onGenerateArmVariants) return
    setArmVariantsBusy(true)
    setArmVariantsError(null)
    try {
      await onGenerateArmVariants(true)
      // Tried at once on the PSD last preflighted with gesture arms.
      if (lastRigPsdRef.current && lastWithArmsRef.current && !importing) void preflightPsd(lastRigPsdRef.current, lastWithExpressionsRef.current, true)
    } catch (reason) {
      setArmVariantsError(userFacingError(reason, labels.armVariantsFailed))
    } finally {
      setArmVariantsBusy(false)
    }
  }

  const commitPsd = async () => {
    if (importing || !preflight) return
    setOperation('commit')
    setStage(null)
    clearError()
    try {
      const imported = await onCommitRigPsd(preflight, recordStage)
      // A followed job's result is put in: the boxes are the user's own again.
      followedSplit.release()
      setResult({
        partCount: imported.partCount,
        score: imported.score,
        activated: true,
      })
      setPreflight(null)
    } catch (reason) {
      failRigImport(
        userFacingError(
          generationFailureMessage(
            reason,
            labels.rigCommitFailed,
            labels.motionSeeThroughTimeout,
            seeThroughErrors,
          ),
          labels.rigCommitFailed,
        ),
      )
    } finally {
      setOperation(null)
    }
  }

  return {
    sourceMasterAssetId,
    mode,
    setMode,
    enhanceTurn,
    enhanceBody,
    bodyKeysOffered,
    enhanceParts,
    enhanceChosen,
    enhanceExpressions,
    expressionsOffered,
    stage,
    decomposeStatus,
    splitNotice: followedSplit.madeWith ? 'followedResult' as const : splitNotice,
    endedJob,
    // The split shown is the portrait's job started elsewhere with other choices.
    following: followedSplit.following,
    followedMadeWith: followedSplit.madeWith,
    cancelSplit,
    retrySplit,
    // A kept job loaded as it was needs nothing of the Space; anything else does.
    retryNeedsSpace: lastFromArchive?.refit !== false,
    // A kept job is used again whatever is ticked; anything else needs a part chosen.
    retryUsesKept: lastFromArchive !== undefined,
    steps,
    result,
    error,
    preflight,
    operation,
    importing,
    tokenDraft,
    tokenError,
    editToken,
    saveToken,
    preflightPsd,
    decomposePsd,
    cancelPreflight,
    redrawOwnFace,
    previewRetryable,
    retryPreview,
    commitPsd,
    aiExpressionsBusy: aiExpressionsBusy || aiExpressionsDrawing,
    aiExpressionsError,
    generateAiExpressions,
    enhanceArms,
    setEnhanceArms: followedSplit.byUser(setEnhanceArms),
    armsOffered,
    armVariantsReady,
    armVariantsBusy: armVariantsBusy || armVariantsDrawing,
    armVariantsError,
    generateArmVariants,
  }
}

export type RigImport = ReturnType<typeof useRigImport>
