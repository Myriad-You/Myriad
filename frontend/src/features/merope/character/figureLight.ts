import type { Anime25DPlayer } from '@myriad/figure/anime25drig'

/** A light as the player is asked for one (setLight). */
export type FigureLightRequest = NonNullable<Parameters<Anime25DPlayer['setLight']>[0]>
/** A light as the player draws it now (light()): every value in range, every default filled in. */
export type FigureLightDrawn = ReturnType<Anime25DPlayer['light']>

/**
 * Every value of a drawn light, each of which figureLightOf gives back: one the renderer adds stops this compiling
 * until it is given back too (and the unit test checks each listed one is).
 */
export const FIGURE_LIGHT_FIELDS = {
  towardX: true, towardY: true,
  keyStrength: true, keyColor: true, keyShadow: true, keyShadowColor: true, keySpread: true, keyRound: true, keyCel: true,
  castStrength: true, castReach: true, castRise: true, castHair: true, castHairReach: true, castHairColor: true,
  rimStrength: true, rimWidth: true, rimWrap: true, rimColor: true,
  glowStrength: true, glowRadius: true, glowColor: true,
  gradeAmount: true, gradeColor: true,
  bokeh: true, dust: true, atmosphereColor: true, atmosphereAccent: true, seed: true,
} as const satisfies Record<keyof FigureLightDrawn, true>

/**
 * The light a player is drawing, as a request that draws it again: what the figure lit her in when it was made, kept
 * to give back after the site has put it out. The figure decides her light (the closed figure lights her, the public
 * one does not); the site only puts it out and gives it back.
 */
export function figureLightOf(drawn: Readonly<FigureLightDrawn>): FigureLightRequest {
  const rgb = (value: readonly [number, number, number]): [number, number, number] => [value[0], value[1], value[2]]
  return {
    angle: Math.atan2(-drawn.towardY, drawn.towardX) * 180 / Math.PI,
    key: {
      strength: drawn.keyStrength, color: rgb(drawn.keyColor), shadow: drawn.keyShadow,
      shadowColor: rgb(drawn.keyShadowColor), spread: drawn.keySpread, round: drawn.keyRound, cel: drawn.keyCel,
    },
    cast: {
      strength: drawn.castStrength, reach: drawn.castReach, rise: drawn.castRise, hair: drawn.castHair,
      hairReach: drawn.castHairReach, hairColor: rgb(drawn.castHairColor),
    },
    rim: { strength: drawn.rimStrength, width: drawn.rimWidth, wrap: drawn.rimWrap, color: rgb(drawn.rimColor) },
    glow: { strength: drawn.glowStrength, radius: drawn.glowRadius, color: rgb(drawn.glowColor) },
    grade: { amount: drawn.gradeAmount, color: rgb(drawn.gradeColor) },
    atmosphere: {
      bokeh: drawn.bokeh, dust: drawn.dust, color: rgb(drawn.atmosphereColor),
      accent: rgb(drawn.atmosphereAccent), seed: drawn.seed,
    },
  }
}
