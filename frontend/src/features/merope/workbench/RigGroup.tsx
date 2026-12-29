import type { ReactNode } from 'react'
import { ANIME25D_PROJECT_NAME, ANIME25D_PROJECT_URL, CREDITED_AUTHORS } from '@myriad/figure/workbench'
import { GitHubProjectBadge, SettingGroup, SettingTitleTag } from '../../../components/settings'
import { useI18n } from '../../../contexts/I18nContext'
import { MODEL_USE_RESTRICTIONS_URL, SEE_THROUGH_PROJECT_NAME, SEE_THROUGH_PROJECT_URL } from './rigProjects'

/** An outfit's rig: whether its portrait has one, and the projects rigs are built on. */
export function RigGroup({
  id,
  ready,
  figure = 'bust',
  children,
}: {
  id: string
  /** This portrait has a rig and moves. */
  ready: boolean
  figure?: 'bust' | 'fullBody'
  /** What can be set on the rig. */
  children?: ReactNode
}) {
  const { t } = useI18n()
  const labels = t.merope
  return (
    <SettingGroup
      title={labels.rigGroup}
      titleExtra={ready ? <SettingTitleTag variant="muted">{labels.rigReadyTitle}</SettingTitleTag> : null}
      description={labels.rigGroupDescription}
      id={id}
    >
      <div className="merope-motion-rig">
        <p className="merope-motion-rig__hint">
          {!ready ? labels.rigNone : figure === 'bust' ? labels.rigReadyHint : labels.rigReadyFullBodyHint}
        </p>
        {ready ? children : null}
        <div className="merope-character-home__credit">
          <p className="merope-character-home__credit-line">
            <GitHubProjectBadge url={SEE_THROUGH_PROJECT_URL} name={SEE_THROUGH_PROJECT_NAME} />
            {labels.anime25dSeeThroughCredit}
          </p>
          <p className="merope-character-home__credit-line">
            {labels.anime25dSeeThroughModelNotice}{' '}
            <a href={MODEL_USE_RESTRICTIONS_URL} target="_blank" rel="noopener noreferrer">
              {labels.anime25dSeeThroughModelTerms}
            </a>
          </p>
          <p className="merope-character-home__credit-line">
            <GitHubProjectBadge url={ANIME25D_PROJECT_URL} name={ANIME25D_PROJECT_NAME} />
            {labels.anime25dRuntimeCredit}
          </p>
          <p className="merope-character-home__thanks">
            {labels.anime25dProjectThanks}
            {CREDITED_AUTHORS.map((person) => (
              <a key={person.handle} href={person.url} target="_blank" rel="noopener noreferrer">
                @{person.handle}
              </a>
            ))}
          </p>
        </div>
      </div>
    </SettingGroup>
  )
}
