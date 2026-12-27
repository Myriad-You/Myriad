import type { WithFinePixels } from '../assets/finerPicture'
import type { WithOwnFace } from '../assets/ownFace'
import type { RigImport } from './useRigImport'
import { SettingsButton } from '../../../components/settings'
import { useI18n } from '../../../contexts/I18nContext'
import { stuckOwnFace } from '../assets/ownFace'
import { PsdReconciliationSummary } from './PsdReconciliationSummary'
import {
  RIG_IMPORT_STEP_ORDER,
  rigDiagnosticMessage,
  rigDiagnosticSeverityLabel,
  rigImportStatusLabel,
  rigImportStepCopy,
} from './rigImportCopy'
import { StagedPartsSummary } from './StagedPartsSummary'

/** Where a PSD import stands: the steps, the score, what to fix, and commit. */
export function RigImportProgress({ rig }: { rig: RigImport }) {
  const { t, format } = useI18n()
  const labels = t.merope
  const { stage, steps, result, error, preflight } = rig
  // Drawings that failed are missing from this preflight: said beside what it is about to activate.
  const missing = [rig.aiExpressionsError, rig.armVariantsError].filter((message) => message !== null)
  // Where hers did not go in, the figure keeps the eyes and mouth it always had: why, and what would change it.
  const ownFace = (preflight?.prepared as WithOwnFace | undefined)?.ownFace
  const stuck = ownFace?.limited ? [] : stuckOwnFace(ownFace)
  if (ownFace?.limited) missing.push(labels.rigOwnFaceDailyLimit)
  else if (stuck.length > 0) missing.push(labels.rigOwnFaceStuck)
  else if (ownFace && ownFace.asked > 0 && !ownFace.eyes && !ownFace.mouth) missing.push(labels.rigOwnFaceMissed)
  if ((preflight?.prepared as WithFinePixels | undefined)?.losesPainting) missing.push(labels.rigFinePaintingLost)
  if (!stage && !result && !error && !preflight) return null
  return (
    <section
      className="merope-motion-rig__status"
      aria-live="polite"
    >
      <strong>{labels.rigPreflightTitle}</strong>
      <ol className="merope-motion-rig__steps">
        {RIG_IMPORT_STEP_ORDER.map((step, index) => {
          const status = steps[step] ?? 'pending'
          const copy = rigImportStepCopy(labels, step)
          return (
            <li
              key={step}
              className={`merope-motion-rig__step is-${status}`}
              aria-current={
                status === 'started' ? 'step' : undefined
              }
            >
              <span
                className="merope-motion-rig__step-marker"
                aria-hidden="true"
              >
                {status === 'completed' ? '✓' : index + 1}
              </span>
              <span className="merope-motion-rig__step-copy">
                <b>{copy.title}</b>
                <span>{copy.description}</span>
              </span>
              <span className="merope-motion-rig__step-state">
                {rigImportStatusLabel(labels, status)}
              </span>
            </li>
          )
        })}
      </ol>
      {stage?.drawing === 'own-face' ? (
        <p className="merope-motion-rig__hint">{labels.rigOwnFaceDrawing}</p>
      ) : null}
      {stage?.drawing === 'finer-picture' ? (
        <p className="merope-motion-rig__hint">{labels.rigFinerPictureMaking}</p>
      ) : null}
      {result ? (
        <div className="merope-motion-rig__summary" role="status">
          <b>
            {format(labels.rigPreflightSummary, {
              parts: result.partCount,
              score: result.score,
            })}
          </b>
          <span>
            {result.activated
              ? labels.rigPreflightActivated
              : labels.rigPreflightReady}
          </span>
        </div>
      ) : null}
      {preflight ? (
        <div className="merope-motion-rig__checks">
          <b>{labels.rigPreflightIssuesTitle}</b>
          {preflight.report.issues.length > 0 ? (
            <ul className="merope-motion-rig__issues">
              {preflight.report.issues
                .slice(0, 6)
                .map((item) => (
                  <li
                    key={`${item.code}:${item.clipId || item.boneId || ''}`}
                  >
                    <span
                      className={`merope-motion-rig__severity is-${item.severity}`}
                    >
                      {rigDiagnosticSeverityLabel(
                        labels,
                        item.severity,
                      )}
                    </span>{' '}
                    {rigDiagnosticMessage(
                      labels,
                      item.code,
                      item.message,
                    )}
                  </li>
                ))}
            </ul>
          ) : (
            <p className="merope-motion-rig__hint">
              {labels.rigPreflightNoIssues}
            </p>
          )}
        </div>
      ) : null}
      {preflight ? (
        <PsdReconciliationSummary
          reconciliation={preflight.prepared.reconciliation}
        />
      ) : null}
      {preflight ? (
        <StagedPartsSummary
          search={preflight.partSearch}
          carried={preflight.prepared.source.anime25dPlayback?.partProfile}
        />
      ) : null}
      {preflight
        ? missing.map((message) => (
            <p key={message} className="merope-motion-rig__hint">{message}</p>
          ))
        : null}
      {stuck.length > 0 ? (
        <SettingsButton
          type="button"
          size="sm"
          disabled={rig.importing}
          confirm={labels.rigOwnFaceRedrawConfirm}
          onClick={() => void rig.redrawOwnFace(stuck)}
        >
          {labels.rigOwnFaceRedraw}
        </SettingsButton>
      ) : null}
      {rig.previewRetryable ? (
        <SettingsButton
          type="button"
          size="sm"
          disabled={rig.importing}
          onClick={() => void rig.retryPreview()}
        >
          {t.common.retry}
        </SettingsButton>
      ) : null}
      {preflight ? (
        <SettingsButton
          type="button"
          size="sm"
          disabled={
            rig.importing ||
            preflight.report.issues.some(
              (item) => item.severity === 'error',
            )
          }
          loading={rig.operation === 'commit'}
          onClick={() => void rig.commitPsd()}
        >
          {labels.motionPsdCommit}
        </SettingsButton>
      ) : null}
    </section>
  )
}
