import type merope from '../../../i18n/merope.zh-CN.json'
import type { NameReading } from '../../../services/agent'
import { useCallback, useEffect, useState } from 'react'
import { useI18n } from '../../../contexts/I18nContext'
import { nameReadingsApi } from '../../../services/agent'
import { SettingsButton } from '../../settings'
import { fill, Section, shortDate, Tag } from './mindParts'

type Copy = typeof merope.mind.readings

/** Codes the server refuses a change with while she is not on the site. */
const AWAY = new Set([
  'host_frozen',
  'host_moved',
  'mind_elsewhere',
  'mind_away',
])

function failure(copy: Copy, error: unknown): string {
  const code = (error as { code?: string } | null)?.code ?? ''
  if (AWAY.has(code)) return copy.failed.away
  if (code === 'name_reading_not_found') return copy.failed.notFound
  return copy.failed.other
}

/**
 * How the character reads names aloud, for the site owner: what she
 * learned, where, and one let go of. Only her voice reads them; the words
 * on screen stay as written.
 */
export default function AgentNameReadings() {
  const { t, locale } = useI18n()
  const copy = t.merope.mind.readings as Copy
  const [list, setList] = useState<NameReading[] | null>(null)
  const [failed, setFailed] = useState(false)
  const [problem, setProblem] = useState<string | null>(null)
  const [confirming, setConfirming] = useState<number | null>(null)
  const [busy, setBusy] = useState(false)

  const load = useCallback(async () => {
    setFailed(false)
    try {
      setList(await nameReadingsApi.list())
    } catch {
      setFailed(true)
    }
  }, [])

  useEffect(() => {
    void load()
  }, [load])

  const forget = async (id: number) => {
    setBusy(true)
    setProblem(null)
    try {
      await nameReadingsApi.forget(id)
      setConfirming(null)
      await load()
    } catch (error) {
      setProblem(failure(copy, error))
    } finally {
      setBusy(false)
    }
  }

  const where = (one: NameReading) => {
    const place = (copy.place as Record<string, string>)[one.learnedIn] ?? one.learnedIn
    return one.toldBy ? fill(copy.toldBy, { name: one.toldBy, place }) : place
  }

  if (failed) {
    return <p className="merope-mind__status" role="alert">{copy.error}</p>
  }
  return (
    <Section
      title={copy.title}
      note={copy.desc}
      count={list?.length}
      empty={list !== null && list.length === 0}
      emptyText={t.merope.mind.empty}
    >
      {problem && <p className="merope-mind__status" role="alert">{problem}</p>}
      {list === null ? (
        <p className="merope-mind__status">{t.merope.mind.loading}</p>
      ) : (
        <ul className="merope-mind__cards">
          {list.map((one) => (
            <li key={one.id} className="merope-mind__card">
              <div>
                <strong>{one.written}</strong>
                {' → '}
                <span>{one.reading}</span>
              </div>
              <div>
                <Tag>{(copy.lang as Record<string, string>)[one.lang] ?? one.lang}</Tag>
                <Tag tone="muted">
                  {(copy.source as Record<string, string>)[one.source] ?? one.source}
                </Tag>
                {one.commonWord && <Tag tone="warn">{copy.commonWord}</Tag>}
                <span className="merope-mind__note">
                  {where(one)} · {shortDate(one.updatedAt, locale)}
                </span>
              </div>
              {confirming === one.id ? (
                <div role="alertdialog" aria-label={copy.forgetTitle}>
                  <span>{fill(copy.forgetMessage, { name: one.written })}</span>
                  <SettingsButton
                    size="sm"
                    variant="danger"
                    loading={busy}
                    onClick={() => void forget(one.id)}
                  >
                    {copy.confirm}
                  </SettingsButton>
                  <SettingsButton size="sm" onClick={() => setConfirming(null)}>
                    {copy.cancel}
                  </SettingsButton>
                </div>
              ) : (
                <SettingsButton size="sm" onClick={() => setConfirming(one.id)}>
                  {copy.forget}
                </SettingsButton>
              )}
            </li>
          ))}
        </ul>
      )}
    </Section>
  )
}
