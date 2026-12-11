import type { FigureLightDrawn } from './figureLight'
import assert from 'node:assert/strict'
import test from 'node:test'
import { FIGURE_LIGHT_FIELDS, figureLightOf } from './figureLight'

/** A drawn light: the renderer's defaults (resolveFigureLight of nothing), the light toward the upper left. */
const DRAWN: FigureLightDrawn = {
  towardX: -Math.SQRT1_2, towardY: -Math.SQRT1_2,
  keyStrength: 0, keyColor: [1, 0.9, 0.75], keyShadow: 0, keyShadowColor: [0.45, 0.45, 0.8], keySpread: 1.4, keyRound: 0.9, keyCel: 0,
  castStrength: 0, castReach: 0.02, castRise: 0.1, castHair: 0, castHairReach: 0.011, castHairColor: [0.9, 0.68, 0.7],
  rimStrength: 0, rimWidth: 0.004, rimWrap: 0.3, rimColor: [1, 0.96, 0.9],
  glowStrength: 0, glowRadius: 0.015, glowColor: [1, 0.96, 0.9],
  gradeAmount: 0, gradeColor: [1, 1, 1],
  bokeh: 0, dust: 0, atmosphereColor: [1, 0.75, 0.4], atmosphereAccent: [0.72, 0.58, 1], seed: 1,
}

test('every value of a drawn light is given back: changing any one changes the request', () => {
  const base = JSON.stringify(figureLightOf(DRAWN))
  for (const field of Object.keys(FIGURE_LIGHT_FIELDS) as (keyof FigureLightDrawn)[]) {
    const value = DRAWN[field]
    const changed = Array.isArray(value)
      ? [value[0] / 2, value[1], value[2]]
      : field === 'towardX' ? 0 : field === 'towardY' ? -1 : (value as number) + 0.25
    const drawn = { ...DRAWN, [field]: changed } as FigureLightDrawn
    assert.notEqual(JSON.stringify(figureLightOf(drawn)), base, field)
  }
  assert.deepEqual(Object.keys(FIGURE_LIGHT_FIELDS).sort(), Object.keys(DRAWN).sort())
})

test('the light toward the upper left is asked for at 135 degrees, and colours are copies', () => {
  const asked = figureLightOf(DRAWN)
  assert.ok(Math.abs(asked.angle! - 135) < 1e-9)
  assert.notEqual(asked.rim!.color, DRAWN.rimColor)
  assert.deepEqual(asked.rim, { strength: 0, width: 0.004, wrap: 0.3, color: [1, 0.96, 0.9] })
})
