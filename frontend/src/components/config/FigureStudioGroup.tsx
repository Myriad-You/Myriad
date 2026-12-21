import type { FigureStudioKey, FigureStudioKeyList } from '../../services/agent/agentApi'
import type { ManagedListItem } from '../settings/ManagedList'
import { LuPalette, LuPlus } from '@lib/icons'

import { useCallback, useEffect, useState } from 'react'
import { API_URL } from '../../config'
import { useConfigI18n as useI18n } from '../../contexts/I18nContext'
import { agentService } from '../../services/agent'
import { ApiError } from '../../services/api'
import { studioConnectionCode } from '../../utils/studioConnection'
import { showStickyToast } from '../../utils/toastManager'
import { userFacingError } from '../../utils/userFacingError'
import {
  InfoActionCard,
  InputItem,
  ManagedList,
  SettingGroup,
  SettingsButton,
} from '../settings'
import './AgentDevicesGroup.css'

/** The Figure Studio apps that edit her figures on this site. Only the site owner sees it. */
export function FigureStudioGroup() {
  const { t, format, locale } = useI18n()
  const c = t.config
  const [list, setList] = useState<FigureStudioKeyList | null>(null)
  const [loading, setLoading] = useState(false)
  const [working, setWorking] = useState(false)
  const [formOpen, setFormOpen] = useState(false)
  const [name, setName] = useState('')
  const [issued, setIssued] = useState<{ id: string; name: string; code: string } | null>(null)

  const tell = useCallback((message: string) => {
    showStickyToast({ message, type: 'error', replaceKey: 'config-figure-studio' })
  }, [])
  const fail = useCallback(
    (error: unknown, fallback: string) => tell(userFacingError(error, fallback)),
    [tell],
  )

  const load = useCallback(async () => {
    setLoading(true)
    try {
      setList(await agentService.listFigureStudioKeys())
    } catch (error) {
      fail(error, c.figureStudioLoadFailed)
    } finally {
      setLoading(false)
    }
  }, [c.figureStudioLoadFailed, fail])

  useEffect(() => {
    void load()
  }, [load])

  const add = useCallback(async () => {
    const trimmed = name.trim()
    if (!trimmed) return
    setWorking(true)
    try {
      const { key, token } = await agentService.addFigureStudioKey(trimmed)
      setIssued({
        id: key.id,
        name: key.name,
        code: studioConnectionCode(API_URL || window.location.origin, token),
      })
      setName('')
      setFormOpen(false)
      await load()
    } catch (error) {
      if (error instanceof ApiError && error.code === 'figure_studio_key_limit')
        tell(format(c.figureStudioLimit, { n: list?.limit ?? 10 }))
      else fail(error, c.figureStudioAddFailed)
    } finally {
      setWorking(false)
    }
  }, [c, fail, format, list?.limit, load, name, tell])

  const remove = useCallback(
    async (key: FigureStudioKey) => {
      setWorking(true)
      try {
        setList(await agentService.removeFigureStudioKey(key.id))
        setIssued((shown) => (shown?.id === key.id ? null : shown))
      } catch (error) {
        fail(error, c.figureStudioRemoveFailed)
        await load()
      } finally {
        setWorking(false)
      }
    },
    [c.figureStudioRemoveFailed, fail, load],
  )

  const time = (iso: string) =>
    new Date(iso).toLocaleString(locale, { dateStyle: 'medium', timeStyle: 'short' })

  const items: ManagedListItem[] = (list?.keys ?? []).map((key) => ({
    id: key.id,
    title: key.name,
    subtitle: key.lastUsedAt
      ? format(c.figureStudioLastUsed, { time: time(key.lastUsedAt) })
      : c.figureStudioNeverUsed,
    meta: `${key.tokenHint}…`,
    actions: [
      {
        key: 'remove',
        label: c.figureStudioRemove,
        onClick: () => void remove(key),
        disabled: working,
        variant: 'danger',
        confirm: format(c.figureStudioRemoveConfirm, { name: key.name }),
      },
    ],
  }))

  return (
    <SettingGroup
      title={c.figureStudioTitle}
      icon={<LuPalette />}
      description={c.figureStudioDesc}
    >
      {issued ? (
        <InfoActionCard
          title={format(c.figureStudioCodeTitle, { name: issued.name })}
          tone="info"
          fields={[
            {
              key: 'code',
              label: c.figureStudioCodeLabel,
              value: issued.code,
              mono: true,
              copyable: true,
            },
          ]}
          actions={[
            {
              key: 'done',
              label: c.figureStudioCodeDone,
              onClick: () => setIssued(null),
              variant: 'secondary',
            },
          ]}
        >
          <p className="info-action-card-lede">{c.figureStudioCodeOnce}</p>
        </InfoActionCard>
      ) : null}
      <ManagedList
        formTitle={c.figureStudioAdd}
        formDescription={c.figureStudioAddDesc}
        formIcon={<LuPlus aria-hidden />}
        formCollapseLabel={t.common.cancel}
        formOpen={formOpen}
        onFormOpenChange={setFormOpen}
        form={(
          <div className="agent-devices-form">
            <InputItem
              itemKey="figure_studio_name"
              label={c.figureStudioName}
              value={name}
              onChange={setName}
              placeholder={c.figureStudioNamePlaceholder}
              inputType="text"
              layout="vertical"
            />
            <SettingsButton
              variant="primary"
              size="sm"
              icon={<LuPlus size={14} />}
              loading={working}
              disabled={working || !name.trim()}
              onClick={() => void add()}
            >
              {c.figureStudioCreate}
            </SettingsButton>
          </div>
        )}
        items={items}
        emptyText={loading ? t.common.loading : list === null ? c.figureStudioLoadFailed : c.figureStudioEmpty}
        loading={loading && list === null}
        working={working}
        maxHeight={null}
      />
    </SettingGroup>
  )
}

export default FigureStudioGroup
