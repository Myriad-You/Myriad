import type { Change, MotionKind, PieceRow } from './edits'
import { SelectItem, SettingsButton, SliderItem } from '../../../../components/settings'
import { useI18n } from '../../../../contexts/I18nContext'
import { motionFor, NO_SHIFT, stiffer } from './edits'

interface Props {
  row: PieceRow
  name: string
  change: Change | undefined
  /** What it may go in front of or behind: other pieces and the body. */
  references: readonly { target: string, name: string }[]
  disabled: boolean
  onChange: (next: Change | undefined) => void
}

/** Kinds of motion offered; `rigid` is only shown when a piece already moves so, in the package or as the draft has it. */
const OFFERED: readonly MotionKind[] = ['sway', 'dangle', 'flutter']

/** The chosen piece's controls: off or on, colour, place and motion. */
export function PieceEditor({ row, name, change, references, disabled, onChange }: Props) {
  const { t } = useI18n()
  const words = t.merope.pieces
  if (row.holdsSkin) return <p className="merope-motion-rig__hint">{words.holdsSkin}</p>
  const kindWords: Record<MotionKind, string> = {
    rigid: words.motionRigid,
    sway: words.motionSway,
    dangle: words.motionDangle,
    flutter: words.motionFlutter,
  }
  const recolor = change?.recolor ?? NO_SHIFT
  const setColor = (key: 'hue' | 'saturation' | 'lightness', value: number) => onChange({ ...change, recolor: { ...recolor, [key]: value } })
  const order = change?.order
  const place = order === undefined ? '' : 'above' in order ? `above:${order.above}` : `below:${order.below}`
  const placeLabel = (target: string, isAbove: boolean) => (isAbove ? words.above : words.below).replace('{name}', target)
  const placeOptions = [
    { value: '', label: words.placeNone },
    ...references.flatMap(reference => [
      { value: `above:${reference.target}`, label: placeLabel(reference.name, true) },
      { value: `below:${reference.target}`, label: placeLabel(reference.name, false) },
    ]),
  ]
  if (order) {
    const missing = 'above' in order ? order.above : order.below
    if (!references.some(reference => reference.target === missing)) {
      placeOptions.push({ value: place, label: placeLabel(missing, 'above' in order) })
    }
  }
  // How it moves after this draft: the draft's choice, else what the package gives it.
  const moving = change?.motion !== undefined ? change.motion : (row.motion ?? null)
  const motionChoice = change?.motion === undefined ? '' : change.motion === null ? 'none' : change.motion.motion
  const now = row.motion ? kindWords[row.motion.motion] : words.motionNone
  return (
    <div className="merope-pieces__editor">
      <div className="merope-pieces__editor-head">
        <strong>{name}</strong>
        <SettingsButton type="button" size="sm" disabled={disabled} onClick={() => onChange({ ...change, removed: !change?.removed })}>
          {change?.removed ? words.restore : words.remove}
        </SettingsButton>
      </div>
      {change?.removed ? null : (
        <>
          <fieldset className="merope-pieces__fieldset">
            <legend>{words.color}</legend>
            <SliderItem itemKey="piece-hue" label={words.hue} min={-180} max={180} step={1} value={recolor.hue} disabled={disabled} onChange={value => setColor('hue', value)} />
            <SliderItem itemKey="piece-saturation" label={words.saturation} min={-100} max={100} step={1} value={recolor.saturation} disabled={disabled} onChange={value => setColor('saturation', value)} />
            <SliderItem itemKey="piece-lightness" label={words.lightness} min={-100} max={100} step={1} value={recolor.lightness} disabled={disabled} onChange={value => setColor('lightness', value)} />
            <SettingsButton type="button" size="sm" disabled={disabled || change?.recolor === undefined} onClick={() => onChange({ ...change, recolor: undefined })}>
              {words.resetColor}
            </SettingsButton>
          </fieldset>
          <div className="merope-pieces__fieldset">
            <SelectItem
              itemKey="piece-place"
              label={words.place}
              value={place}
              disabled={disabled}
              options={placeOptions}
              onChange={(value) => {
                const target = value.slice(6)
                onChange({ ...change, order: value === '' ? undefined : value.startsWith('above:') ? { above: target } : { below: target } })
              }}
            />
            {order ? <p className="merope-motion-rig__hint">{words.placeLater}</p> : null}
          </div>
          <div className="merope-pieces__fieldset">
            <SelectItem
              itemKey="piece-motion"
              label={words.motion}
              description={words.motionNow.replace('{what}', now)}
              value={motionChoice}
              disabled={disabled}
              options={row.mixedParts
                ? [
                    { value: '', label: words.motionKeep },
                    { value: 'none', label: words.motionNone },
                  ]
                : [
                    { value: '', label: words.motionKeep },
                    { value: 'none', label: words.motionNone },
                    ...OFFERED.map(kind => ({ value: kind, label: kindWords[kind] })),
                    ...(row.motion?.motion === 'rigid' || change?.motion?.motion === 'rigid' ? [{ value: 'rigid', label: kindWords.rigid }] : []),
                  ]}
              onChange={(value) => {
                const motion = value === '' ? undefined : value === 'none' ? null : change?.motion?.motion === value ? change.motion : motionFor(row, value as MotionKind, change?.motion ?? row.motion)
                onChange({ ...change, motion })
              }}
            />
            {row.mixedParts ? <p className="merope-motion-rig__hint">{words.mixedParts}</p> : null}
            {moving && moving.motion !== 'rigid' && !row.mixedParts ? (
              <div className="merope-pieces__stiffness">
                <span>{words.stiffness.replace('{n}', String(Math.round(moving.stiffness * 100)))}</span>
                <SettingsButton type="button" size="sm" disabled={disabled || moving.stiffness >= 1} onClick={() => onChange({ ...change, motion: stiffer(moving, 1) })}>
                  {words.tooSoft}
                </SettingsButton>
                <SettingsButton type="button" size="sm" disabled={disabled || moving.stiffness <= 0} onClick={() => onChange({ ...change, motion: stiffer(moving, -1) })}>
                  {words.tooStiff}
                </SettingsButton>
              </div>
            ) : null}
            {change?.motion !== undefined ? <p className="merope-motion-rig__hint">{words.motionLater}</p> : null}
          </div>
        </>
      )}
    </div>
  )
}
