import type { AuthoredExpressionKind } from '@myriad/figure/rig'
import type { RigImport, RigMode } from './useRigImport'
import { ANIME25D_PROJECT_NAME, ANIME25D_PROJECT_URL, CREDITED_AUTHORS } from '@myriad/figure/workbench'
import { useRef } from 'react'
import {
  CheckboxItem,
  GitHubProjectBadge,
  InputItem,
  SettingsButton,
  SettingTitleTag,
} from '../../../components/settings'
import { useI18n } from '../../../contexts/I18nContext'
import { ARM_VARIANT_KEYS } from '../armVariantsApi'
import { enhancePlanOf } from './enhanceEstimate'
import { EnhanceProgress } from './EnhanceProgress'
import { FaceTabs } from './FaceTabs'
import { aiExpressionLabel, followedImportWords, turnKeysProgress } from './rigImportCopy'
import { RigImportProgress } from './RigImportProgress'
import { useOpeningRigMode } from './rigMode'
import {
  MODEL_USE_RESTRICTIONS_URL,
  SEE_THROUGH_PROJECT_NAME,
  SEE_THROUGH_PROJECT_URL,
} from './seeThroughProject'
import { SeeThroughSpaceField } from './SeeThroughSpaceField'
import { useStrandedFocus } from './strandedFocus'
import { TurnArchiveList } from './TurnArchiveList'

type MeropeLabels = ReturnType<typeof useI18n>['t']['merope']

function modeLabel(labels: MeropeLabels, figure: 'bust' | 'fullBody', mode: RigMode): string {
  if (figure === 'bust') return mode === 'plain' ? labels.rigModeBust : labels.rigModeBustEnhanced
  return mode === 'plain' ? labels.rigModeFullBody : labels.rigModeFullBodyEnhanced
}

/**
 * Beside the rig group's title: whether the rig is active, the mode it was
 * made in, and a tag that opens the other mode. The mode tags only while this
 * portrait has a rig.
 */
export function RigModeTags({
  rig,
  activeMode,
  figure = 'bust',
  ready = false,
}: {
  rig: RigImport
  activeMode: RigMode | null
  figure?: 'bust' | 'fullBody'
  /** The rig plays: its motion can be checked in the preview. */
  ready?: boolean
}) {
  const { t, format } = useI18n()
  const labels = t.merope
  const other: RigMode = rig.mode === 'enhanced' ? 'plain' : 'enhanced'
  return (
    <>
      {ready ? (
        <SettingTitleTag variant="muted" title={figure === 'bust' ? labels.rigReadyHint : labels.rigReadyFullBodyHint}>
          {labels.rigReadyTitle}
        </SettingTitleTag>
      ) : null}
      {activeMode ? (
        <>
          <SettingTitleTag variant="muted">
            {format(labels.rigModeActive, { mode: modeLabel(labels, figure, activeMode) })}
          </SettingTitleTag>
          <SettingTitleTag disabled={rig.importing} onClick={() => rig.setMode(other)}>
            {format(labels.rigModeSwitch, { mode: modeLabel(labels, figure, other) })}
          </SettingTitleTag>
        </>
      ) : null}
    </>
  )
}

interface Props {
  rig: RigImport
  seeThroughTokenConfigured: boolean
  /** Expressions the image model has redrawn for the current portrait. */
  aiExpressions: readonly AuthoredExpressionKind[]
  canGenerateAiExpressions: boolean
  /** Whose kept turn-keys jobs to list: null (default) the worn bust, else that outfit. */
  archiveOutfitId?: string | null
  /** Names the two modes: bust / bust enhanced, or full body / full body enhanced. */
  figure?: 'bust' | 'fullBody'
  /** The mode the active rig was made in (activeRigMode); null when there is none for this portrait. */
  activeMode?: RigMode | null
}

/** The worn outfit's rig: get a layered PSD in, check it, and put it on. */
export function RigImportPanel({
  rig,
  seeThroughTokenConfigured,
  aiExpressions,
  canGenerateAiExpressions,
  archiveOutfitId = null,
  figure = 'bust',
  activeMode = null,
}: Props) {
  const { t, format } = useI18n()
  const labels = t.merope
  const rigPsdInputRef = useRef<HTMLInputElement>(null)
  // A split's progress (and its cancel button) gone, the focus it had goes to what is said of its end.
  const panelRef = useRef<HTMLDivElement>(null)
  const noticeRef = useRef<HTMLDivElement>(null)
  useStrandedFocus(panelRef, noticeRef, rig.splitNotice)
  const { importing, operation } = rig
  const modes: Array<{ value: RigMode; label: string }> = [
    { value: 'plain', label: modeLabel(labels, figure, 'plain') },
    { value: 'enhanced', label: modeLabel(labels, figure, 'enhanced') },
  ]
  // Opens on the mode the active rig was made in; the other one is a switch away.
  useOpeningRigMode(activeMode, operation === 'decompose', rig.setMode)
  // The plain rig is an uploaded PSD; See-through is the enhanced one's.
  const enhancing = rig.mode === 'enhanced'
  const nothingChosen = enhancing && !rig.enhanceChosen
  const decomposeLabel = operation === 'decompose'
    ? (rig.decomposeStatus ? turnKeysProgress(labels, rig.decomposeStatus) : labels.motionSeeThroughGenerating)
    : labels.rigEnhanceGenerate
  const seeThroughSetup = (
    <>
      <InputItem
        itemKey="see-through-hf-token"
        label={labels.motionSeeThroughToken}
        labelAccessory={
          <SettingTitleTag
            onClick={() =>
              window.open(
                'https://huggingface.co/settings/tokens',
                '_blank',
                'noopener,noreferrer',
              )
            }
          >
            {labels.motionSeeThroughTokenCreate}
          </SettingTitleTag>
        }
        description={labels.motionSeeThroughTokenDescription}
        value={
          rig.tokenDraft ||
          (seeThroughTokenConfigured ? '••••••••' : '')
        }
        onChange={rig.editToken}
        inputType="password"
        autoComplete="off"
        placeholder="hf_…"
        variant="clickToEdit"
        emptyLabel={labels.motionSeeThroughTokenMissing}
        editLabel={labels.motionSeeThroughTokenEdit}
        saveLabel={labels.motionSeeThroughTokenSave}
        cancelLabel={labels.motionSeeThroughTokenCancel}
        onCommit={rig.saveToken}
        error={rig.tokenError}
        clearable={false}
      />
      <SeeThroughSpaceField />
    </>
  )
  const decomposeButton = (
    <SettingsButton
      type="button"
      size="sm"
      disabled={importing || !seeThroughTokenConfigured || nothingChosen}
      loading={operation === 'decompose'}
      onClick={() => void rig.decomposePsd()}
    >
      {nothingChosen ? labels.rigEnhanceNone : decomposeLabel}
    </SettingsButton>
  )
  const progressPlan = rig.decomposeStatus ? enhancePlanOf(rig.decomposeStatus, rig.enhanceParts) : null
  // A loading button shows only its spinner: the job's steps and time left are shown below it,
  // and once the split is back, the preflight's own steps (RigImportProgress).
  const preflighting = Object.keys(rig.steps).length > 0
  const status = rig.decomposeStatus
  // Offered while the job runs on the server; one already done or failed has nothing to stop.
  const cancellable = operation === 'decompose' && status !== null && status.stage !== 'done' && status.stage !== 'failed'
    && rig.splitNotice !== 'finishedFirst'
  const notice = rig.splitNotice
  const decomposeProgress = (
    <>
      {operation === 'decompose' && status && progressPlan ? (
        <EnhanceProgress
          plan={progressPlan}
          status={status}
          onCancel={cancellable ? () => void rig.cancelSplit() : undefined}
          cancelling={notice === 'cancelling'}
          startedElsewhere={rig.following}
        />
      ) : operation === 'decompose' && !preflighting ? (
        <p className="merope-motion-rig__hint" role="status" aria-live="polite">
          {decomposeLabel}
        </p>
      ) : null}
      <div ref={noticeRef} tabIndex={-1}>
        {notice === 'cancelFailed' ? (
          <p className="merope-motion-rig__hint" role="alert">{labels.rigJobCancelFailed}</p>
        ) : notice === 'finishedFirst' ? (
          <p className="merope-motion-rig__hint" role="status">{labels.rigJobFinishedFirst}</p>
        ) : notice === 'following' ? (
          <p className="merope-motion-rig__hint" role="status">{labels.rigJobFollowingOther}</p>
        ) : notice === 'followedResult' && rig.followedMadeWith ? (
          <p className="merope-motion-rig__hint" role="status">{followedImportWords(labels, rig.followedMadeWith)}</p>
        ) : notice === 'followedFailed' ? (
          <p className="merope-motion-rig__hint" role="alert">{labels.rigJobFollowedFailed}</p>
        ) : notice === 'followedCancelled' ? (
          <p className="merope-motion-rig__hint" role="status">{labels.rigJobFollowedCancelled}</p>
        ) : notice === 'cancelled' ? (
          <p className="merope-motion-rig__hint" role="status">{labels.rigJobCancelled}</p>
        ) : notice === 'lost' || notice === 'followedLost' ? (
          <section className="merope-motion-rig__status" role="alert">
            <strong>{labels.rigJobLostTitle}</strong>
            <p className="merope-motion-rig__hint">{notice === 'lost' ? labels.rigJobLost : labels.rigJobFollowedLost}</p>
            <span className="merope-turn-archives__actions">
              <SettingsButton
                type="button"
                size="sm"
                disabled={importing || (!seeThroughTokenConfigured && rig.retryNeedsSpace) || (nothingChosen && !rig.retryUsesKept)}
                onClick={() => void rig.retrySplit()}
              >
                {labels.rigJobRetry}
              </SettingsButton>
            </span>
          </section>
        ) : null}
        {/* How the last job ended without a result stays, a reload after it too, until set aside here or another starts. */}
        {rig.endedJob.ended && !importing ? (
          <span className="merope-turn-archives__actions">
            <SettingsButton type="button" size="sm" onClick={() => void rig.endedJob.dismiss()}>
              {labels.rigJobDismiss}
            </SettingsButton>
          </span>
        ) : null}
        {rig.endedJob.ended && rig.endedJob.dismissFailed ? (
          <p className="merope-motion-rig__hint" role="alert">{labels.rigJobDismissFailed}</p>
        ) : null}
        {/* Said once the result is back, until another job starts: it is not among the assets below. */}
        {rig.endedJob.notKept ? (
          <p className="merope-motion-rig__hint" role="alert">{labels.rigJobNotKept}</p>
        ) : null}
      </div>
    </>
  )
  return (
    <div ref={panelRef} className="merope-motion-rig">
      {/* With a rig, its mode's tags sit beside the group's title (RigModeTags). */}
      {activeMode ? null : (
        <FaceTabs
          className="merope-motion-rig__tabs"
          ariaLabel={labels.rigGroup}
          value={rig.mode}
          options={modes}
          onChange={(mode) => { if (!importing) rig.setMode(mode) }}
        />
      )}
      <p className="merope-motion-rig__hint">
        {!enhancing
          ? labels.rigModePlainHint
          : figure === 'bust' ? labels.rigModeEnhancedHint : labels.rigModeEnhancedFullBodyHint}
      </p>
      <div className="merope-character-home__credit">
        <p className="merope-character-home__credit-line">
          <GitHubProjectBadge
            url={SEE_THROUGH_PROJECT_URL}
            name={SEE_THROUGH_PROJECT_NAME}
          />
          {labels.anime25dSeeThroughCredit}
        </p>
        <p className="merope-character-home__credit-line">
          {labels.anime25dSeeThroughModelNotice}{' '}
          <a href={MODEL_USE_RESTRICTIONS_URL} target="_blank" rel="noopener noreferrer">
            {labels.anime25dSeeThroughModelTerms}
          </a>
        </p>
        <p className="merope-character-home__credit-line">
          <GitHubProjectBadge
            url={ANIME25D_PROJECT_URL}
            name={ANIME25D_PROJECT_NAME}
          />
          {labels.anime25dRuntimeCredit}
        </p>
        <p className="merope-character-home__thanks">
          {labels.anime25dProjectThanks}
          {CREDITED_AUTHORS.map((person) => (
            <a
              key={person.handle}
              href={person.url}
              target="_blank"
              rel="noopener noreferrer"
            >
              @{person.handle}
            </a>
          ))}
        </p>
      </div>
      {enhancing ? (
        <section className="merope-motion-rig__path">
          {seeThroughSetup}
          <CheckboxItem
            itemKey="rig-enhance-turn"
            label={labels.rigEnhanceTurn}
            description={figure === 'bust' ? labels.rigEnhanceTurnHint : labels.rigEnhanceTurnFullBodyHint}
            value={rig.enhanceTurn}
            onChange={rig.setEnhanceTurn}
            disabled={importing}
          />
          {rig.bodyKeysOffered ? (
            <CheckboxItem
              itemKey="rig-enhance-body"
              label={labels.rigEnhanceBody}
              description={labels.rigEnhanceBodyHint}
              value={rig.enhanceBody}
              onChange={rig.setEnhanceBody}
              disabled={importing}
            />
          ) : null}
          {rig.expressionsOffered ? (
            <CheckboxItem
              itemKey="rig-enhance-expressions"
              label={labels.rigEnhanceExpressions}
              description={labels.rigEnhanceExpressionsHint}
              value={rig.enhanceExpressions}
              onChange={rig.setEnhanceExpressions}
              disabled={importing}
            />
          ) : null}
          {/* Being drawn shows even unchosen: begun before a reload, or in another tab. */}
          {rig.expressionsOffered && (rig.enhanceExpressions || rig.aiExpressionsBusy) ? (
            <p className="merope-motion-rig__hint" role={rig.aiExpressionsBusy ? 'status' : undefined}>
              {rig.aiExpressionsBusy && aiExpressions.length === 0
                ? labels.aiExpressionsGenerating
                : aiExpressions.length > 0
                  ? format(labels.aiExpressionsReady, {
                      kinds: aiExpressions
                        .map((kind) => aiExpressionLabel(labels, kind))
                        .join(' / '),
                    })
                  : labels.aiExpressionsNone}
            </p>
          ) : null}
          {rig.aiExpressionsError ? (
            <p className="merope-motion-rig__hint" role="alert">
              {rig.aiExpressionsError}
            </p>
          ) : null}
          {rig.armsOffered ? (
            <CheckboxItem
              itemKey="rig-enhance-arms"
              label={labels.rigEnhanceArms}
              description={labels.rigEnhanceArmsHint}
              value={rig.enhanceArms}
              onChange={rig.setEnhanceArms}
              disabled={importing}
            />
          ) : null}
          {/* Being drawn shows even unchosen: begun before a reload, or in another tab. */}
          {rig.armsOffered && (rig.enhanceArms || rig.armVariantsBusy) ? (
            <p className="merope-motion-rig__hint" role={rig.armVariantsBusy ? 'status' : undefined}>
              {rig.armVariantsBusy
                ? labels.armVariantsGenerating
                : rig.armVariantsReady > 0
                  ? format(labels.armVariantsReady, { count: rig.armVariantsReady, total: ARM_VARIANT_KEYS.length })
                  : labels.armVariantsNone}
            </p>
          ) : null}
          {rig.armVariantsError ? (
            <p className="merope-motion-rig__hint" role="alert">
              {rig.armVariantsError}
            </p>
          ) : null}
          <span className="merope-turn-archives__actions">
            {decomposeButton}
            {/* Also after a drawing failed with none made yet: drawn again without splitting again. */}
            {canGenerateAiExpressions && (rig.enhanceExpressions || rig.aiExpressionsBusy)
              && (aiExpressions.length > 0 || rig.aiExpressionsError) ? (
              <SettingsButton
                type="button"
                size="sm"
                disabled={rig.aiExpressionsBusy || importing}
                loading={rig.aiExpressionsBusy}
                confirm={labels.aiExpressionsConfirm}
                onClick={() => void rig.generateAiExpressions()}
              >
                {rig.aiExpressionsBusy
                  ? labels.aiExpressionsGenerating
                  : labels.aiExpressionsRegenerate}
              </SettingsButton>
            ) : null}
            {rig.armsOffered && (rig.enhanceArms || rig.armVariantsBusy) && rig.armVariantsReady > 0 ? (
              <SettingsButton
                type="button"
                size="sm"
                disabled={rig.armVariantsBusy || importing}
                loading={rig.armVariantsBusy}
                confirm={labels.armVariantsConfirm}
                onClick={() => void rig.generateArmVariants()}
              >
                {rig.armVariantsBusy
                  ? labels.armVariantsGenerating
                  : labels.armVariantsRegenerate}
              </SettingsButton>
            ) : null}
          </span>
          {decomposeProgress}
          <TurnArchiveList
            outfitId={archiveOutfitId}
            masterAssetId={rig.sourceMasterAssetId}
            busy={importing}
            canRefit={seeThroughTokenConfigured}
            onRefit={(archiveId) => void rig.decomposePsd({ id: archiveId, refit: true })}
            onLoad={(archiveId) => void rig.decomposePsd({ id: archiveId, refit: false })}
          />
        </section>
      ) : (
        <section className="merope-motion-rig__path">
          <SettingsButton
            type="button"
            size="sm"
            disabled={importing}
            loading={operation === 'manual'}
            onClick={() => rigPsdInputRef.current?.click()}
          >
            {operation === 'manual'
              ? labels.motionPsdUploading
              : labels.motionPsdUpload}
          </SettingsButton>
        </section>
      )}
      <input
        ref={rigPsdInputRef}
        type="file"
        accept=".psd,image/vnd.adobe.photoshop"
        hidden
        onChange={(event) => {
          const file = event.currentTarget.files?.[0]
          event.currentTarget.value = ''
          if (file) void rig.preflightPsd(file)
        }}
      />
      {operation === 'manual' && (
        <SettingsButton
          type="button"
          size="sm"
          onClick={rig.cancelPreflight}
        >
          {labels.motionSeeThroughTokenCancel}
        </SettingsButton>
      )}
      <RigImportProgress rig={rig} />
    </div>
  )
}
