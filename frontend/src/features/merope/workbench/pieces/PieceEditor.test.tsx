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

/** The editor itself, with the settings controls it is made of stood in for: which of its two spring buttons are there. */
async function springButtons() {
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
  const parts: Record<string, unknown> = {
    '../../../../contexts/I18nContext': { useI18n: () => ({ t: { merope } }) },
    '../../../../components/settings': {
      SettingsButton: ({ children }: { children: string }) => createElement('button', null, children),
      SelectItem: () => null,
      SliderItem: () => null,
    },
    './edits': edits,
  }
  const module = { exports: {} as { PieceEditor: (props: object) => null } }
  compileFunction(bundle.outputFiles[0].text, ['require', 'module', 'exports'])((path: string) => parts[path] ?? require(path), module, module.exports)
  return (row: PieceRow, change?: Change) => {
    const html = renderToStaticMarkup(createElement(module.exports.PieceEditor, { row, name: 'bow', change, references: [], disabled: false, onChange: () => {} }))
    return [merope.pieces.tooSoft, merope.pieces.tooStiff].filter(word => html.includes(`>${word}</button>`)).length
  }
}

test('a piece that is still has no buttons for how springy it is: pressed, they would make it still by hand', async () => {
  const buttons = await springButtons()
  const motion = (kind: Motion['motion']): Motion => ({ motion: kind, anchor: [0, 0], bone: 'head', material: 'cloth', stiffness: 0.5, weight: 0.5 })
  const row = (kind: Motion['motion']): PieceRow => ({ target: 'headwear:bow', role: 'headwear', layers: ['headwear:bow'], holdsSkin: false, mixedParts: false, hangsFrom: [0, 0], motion: motion(kind) })
  assert.equal(buttons(row('sway')), 2)
  assert.equal(buttons(row('rigid')), 0)
  assert.equal(buttons(row('rigid'), { motion: motion('sway') }), 2)
  assert.equal(buttons(row('sway'), { motion: motion('rigid') }), 0)
})
