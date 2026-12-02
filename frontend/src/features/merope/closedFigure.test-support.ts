import type { MeropeRigManifest } from '@myriad/figure/rig'
import { FigureError } from '@myriad/figure'
import { diagnoseRig } from '@myriad/figure/rig'

/**
 * Whether figure/ is the closed figure bundle (Myriad's direction and rig tools on the public mechanism) rather than
 * the public mechanism as the submodule pins it, read from the figure itself: the public one's rig tools are
 * stand-ins that fail at once with rigToolsAbsent. Nothing else (no environment variable) decides it, so a test that
 * needs the closed figure runs wherever the closed figure is installed.
 */
export const closedFigure: boolean = (() => {
  try {
    diagnoseRig({} as MeropeRigManifest)
  }
  catch (error) {
    return !(error instanceof FigureError && error.code === 'rigToolsAbsent')
  }
  return true
})()

/** The skip for a test that needs the closed figure, as node:test takes it: false where it is installed. */
export function needsClosedFigure(why: string): false | string {
  return closedFigure ? false : `needs the closed figure bundle (scripts/figure-closed.sh): ${why}`
}
