import React, { useCallback } from 'react'
import { useConfigI18n as useI18n } from '../../contexts/I18nContext'
import {
  InputItem,
  NumberItem,
  SettingGroup,
  SettingSection,
  SwitchItem,
  useSettingGuide,
} from '../settings'
import MyriadConfigIcon from './MyriadConfigIcon'

interface ConfigField {
  key: string
  label: string
  field_type: string
  value: string
  placeholder: string
  required: boolean
}

interface TripoConfigSectionProps {
  configFields: ConfigField[]
  /** The server's factory values, shown for a field left blank. */
  defaults?: Readonly<Record<string, string>>
  updateValue: (key: string, value: string) => void
  title: string
  icon: React.ReactNode
  description: string
  sectionId?: string
}

export const TripoConfigSection: React.FC<TripoConfigSectionProps> = ({
  configFields,
  defaults,
  updateValue,
  title,
  icon,
  description,
  sectionId,
}) => {
  const { t } = useI18n()
  const { catalog: g, bindGuide } = useSettingGuide()
  const value = useCallback(
    (key: string) =>
      configFields.find((field) => field.key === key)?.value ||
      defaults?.[key] ||
      '',
    [configFields, defaults],
  )
  const enabled = ['true', '1'].includes(value('tripo_enabled'))

  return (
    <SettingSection
      sectionId={sectionId}
      title={title}
      icon={icon}
      description={description}
    >
      <SettingGroup
        title={t.config.tripoConnection}
        icon={<MyriadConfigIcon kind="tripo" />}
        description={t.config.tripoConnectionDesc}
        {...bindGuide('tripo.connection', g.tripo.connection)}
      >
        <SwitchItem
          itemKey="tripo_enabled"
          label={t.config.tripoEnabled}
          description={t.config.tripoEnabledDesc}
          value={enabled}
          onChange={(checked) =>
            updateValue('tripo_enabled', checked ? 'true' : 'false')
          }
          {...bindGuide('tripo.enabled', g.tripo.enabled)}
        />
        <InputItem
          itemKey="tripo_api_key"
          label={t.config.tripoApiKey}
          description={t.config.tripoApiKeyDesc}
          value={value('tripo_api_key')}
          onChange={(next) => updateValue('tripo_api_key', next)}
          inputType="password"
          placeholder="Get from platform.tripo3d.ai"
          disabled={!enabled}
          {...bindGuide('tripo.apiKey', g.tripo.apiKey)}
        />
        <InputItem
          itemKey="tripo_base_url"
          label={t.config.tripoBaseUrl}
          value={value('tripo_base_url')}
          onChange={(next) => updateValue('tripo_base_url', next)}
          placeholder={defaults?.tripo_base_url}
          disabled={!enabled}
          {...bindGuide('tripo.baseUrl', g.tripo.baseUrl)}
        />
        <InputItem
          itemKey="tripo_model"
          label={t.config.tripoModel}
          value={value('tripo_model')}
          onChange={(next) => updateValue('tripo_model', next)}
          placeholder={defaults?.tripo_model}
          disabled={!enabled}
          {...bindGuide('tripo.model', g.tripo.model)}
        />
        <NumberItem
          itemKey="tripo_face_limit"
          label={t.config.tripoFaceLimit}
          description={t.config.tripoFaceLimitDesc}
          value={Number(value('tripo_face_limit'))}
          onChange={(next) => updateValue('tripo_face_limit', String(next))}
          min={50}
          max={20000}
          step={250}
          disabled={!enabled}
          {...bindGuide('tripo.faceLimit', g.tripo.faceLimit)}
        />
        <NumberItem
          itemKey="tripo_max_download_mb"
          label={t.config.tripoMaxDownload}
          value={Number(value('tripo_max_download_mb'))}
          onChange={(next) =>
            updateValue('tripo_max_download_mb', String(next))
          }
          min={1}
          max={150}
          unit="MB"
          disabled={!enabled}
          {...bindGuide('tripo.maxDownload', g.tripo.maxDownload)}
        />
        <NumberItem
          itemKey="tripo_poll_interval_seconds"
          label={t.config.tripoPollInterval}
          value={Number(value('tripo_poll_interval_seconds'))}
          onChange={(next) =>
            updateValue('tripo_poll_interval_seconds', String(next))
          }
          min={2}
          max={60}
          unit="s"
          disabled={!enabled}
          {...bindGuide('tripo.pollInterval', g.tripo.pollInterval)}
        />
        <NumberItem
          itemKey="tripo_task_timeout_seconds"
          label={t.config.tripoTaskTimeout}
          value={Number(value('tripo_task_timeout_seconds'))}
          onChange={(next) =>
            updateValue('tripo_task_timeout_seconds', String(next))
          }
          min={60}
          max={3600}
          unit="s"
          disabled={!enabled}
          {...bindGuide('tripo.taskTimeout', g.tripo.taskTimeout)}
        />
      </SettingGroup>
    </SettingSection>
  )
}

export default TripoConfigSection
