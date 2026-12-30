import * as player from '@myriad/figure/anime25drig'

/**
 * Whether figure/ is the closed figure bundle (Myriad's direction on the public mechanism) rather than the public
 * mechanism as the submodule pins it, read from the figure itself: only Myriad's direction names the light she stands
 * in. Nothing else (no environment variable) decides it, so a test that needs the closed figure runs wherever the
 * closed figure is installed.
 */
export const closedFigure: boolean = 'HER_LIGHT' in player

/** The skip for a test that needs the closed figure, as node:test takes it: false where it is installed. */
export function needsClosedFigure(why: string): false | string {
  return closedFigure ? false : `needs the closed figure bundle (scripts/figure-closed.sh): ${why}`
}
