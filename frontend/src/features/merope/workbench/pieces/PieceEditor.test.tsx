import type { Change, Motion, PieceRow } from './edits'
import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { test } from 'node:test'
import { compileFunction } from 'node:vm'
import merope from '../../../../i18n/merope.en-US.json'
import * as edits from './edits'

const require = createRequire(import.meta.url)
const { build } = createRequire(import.meta.resolve('tsx/package.json'))('esbuild')
const { createElement } = require('react') as typeof import('react')
const { renderToStaticMarkup } = require('react-dom/server') as typeof import('react-dom/server')

interface Select { itemKey: string, value: string, options: { value: string }[] }

/** The editor itself, with the settings controls it is made of stood in for: how many of its two spring buttons are there, and its choice of motion. */
async function editor() {
  const bundle = await build({
    entryPoints: [new URL('./PieceEditor.tsx', import.meta.url).pathname],
    bundle: true,
    write: false,
    platform: 'node',
    format: 'cjs',
    jsx: 'automatic',
    packages: 'external',
    external: ['../*', './edits'],
  })
  const selects: Select[] = []
  const parts: Record<string, unknown> = {
    '../../../../contexts/I18nContext': { useI18n: () => ({ t: { merope } }) },
    '../../../../components/settings': {
      SettingsButton: ({ children }: { children: string }) => createElement('button', null, children),
      SelectItem: (props: Select) => {
        selects.push(props)
        return null
      },
      SliderItem: () => null,
    },
    './edits': edits,
  }
  const module = { exports: {} as { PieceEditor: (props: object) => null } }
  compileFunction(bundle.outputFiles[0].text, ['require', 'module', 'exports'])((path: string) => parts[path] ?? require(path), module, module.exports)
  return (row: PieceRow, change?: Change) => {
    selects.length = 0
    const html = renderToStaticMarkup(createElement(module.exports.PieceEditor, { row, name: 'bow', change, references: [], disabled: false, onChange: () => {} }))
    const { value, options } = selects.find(select => select.itemKey === 'piece-motion')!
    return {
      springs: [merope.pieces.tooSoft, merope.pieces.tooStiff].filter(word => html.includes(`>${word}</button>`)).length,
      chosen: value,
      offered: options.map(option => option.value),
    }
  }
}

const motion = (kind: Motion['motion']): Motion => ({ motion: kind, anchor: [0, 0], bone: 'head', material: 'cloth', stiffness: 0.5, weight: 0.5 })
const row = (kind: Motion['motion']): PieceRow => ({ target: 'headwear:bow', role: 'headwear', layers: ['headwear:bow'], holdsSkin: false, mixedParts: false, hangsFrom: [0, 0], motion: motion(kind) })

test('a piece that is still has no buttons for how springy it is: pressed, they would make it still by hand', async () => {
  const drawn = await editor()
  assert.equal(drawn(row('sway')).springs, 2)
  assert.equal(drawn(row('rigid')).springs, 0)
  assert.equal(drawn(row('rigid'), { motion: motion('sway') }).springs, 2)
  assert.equal(drawn(row('sway'), { motion: motion('rigid') }).springs, 0)
})

test('a piece a record makes still is shown as that: a choice not among those offered shows as the first, as it is', async () => {
  const drawn = await editor()
  const kinds = ['', 'none', 'sway', 'dangle', 'flutter']
  const { chosen, offered } = drawn(row('sway'), { motion: motion('rigid') })
  assert.equal(chosen, 'rigid')
  assert.deepEqual(offered, [...kinds, 'rigid'])
  assert.deepEqual(drawn(row('rigid')).offered, [...kinds, 'rigid'])
  assert.deepEqual(drawn(row('sway')).offered, kinds, 'not offered to one that swings')
  assert.deepEqual(drawn(row('sway'), { motion: motion('dangle') }).offered, kinds)
})
