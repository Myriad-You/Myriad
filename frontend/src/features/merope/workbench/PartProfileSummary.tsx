import type { Anime25DPart, Anime25DPartProfile } from '@myriad/figure/workbench'
import { SettingGroup } from '../../../components/settings'
import { useI18n } from '../../../contexts/I18nContext'

type Labels = ReturnType<typeof useI18n>['t']['merope']

/** The parts of the figure on stage that move on their own, as its package lists them, and how each moves. */
export function PartProfileSummary({ profile }: { profile: Anime25DPartProfile | undefined }) {
  const { t, format } = useI18n()
  const labels = t.merope
  if (profile?.source !== 'ai-vision' || !profile.parts.length) return null
  return (
    <SettingGroup
      title={labels.rigPartsTitle}
      description={labels.rigPartsHint}
      descriptionVisible
      collapsible
      defaultExpanded={false}
      id="merope-moving-parts"
    >
      <ul className="merope-motion-rig__issues">
        {profile.parts.map((part) => (
          <li key={`${part.name}:${part.anchor.join(',')}`}>
            {format(labels.rigPartsItem, { name: part.name, motion: motionLabel(labels, part.motion), material: part.material })}
          </li>
        ))}
      </ul>
    </SettingGroup>
  )
}

function motionLabel(labels: Labels, motion: Anime25DPart['motion']): string {
  return {
    rigid: labels.rigPartMotionRigid,
    sway: labels.rigPartMotionSway,
    dangle: labels.rigPartMotionDangle,
    flutter: labels.rigPartMotionFlutter,
  }[motion]
}
