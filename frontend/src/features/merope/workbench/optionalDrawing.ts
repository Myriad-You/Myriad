/**
 * A drawing the enhanced rig can go in without (the redrawn expressions, the
 * gesture arms): when it fails, the failure is told and not thrown, so the
 * split made beside it (a quarter of an hour of work) is still preflighted,
 * with the drawings there are.
 */
export function optionalDrawing(
  drawing: Promise<void> | undefined,
  failed: (reason: unknown) => void,
): Promise<void> {
  return drawing ? drawing.catch(failed) : Promise.resolve()
}

/**
 * The page's own drawings for a split, both begun at once and each optional
 * (`optionalDrawing`): the expressions redrawn when `expressions` asks for
 * them, the gesture arms when `arms` does. Each one's error is cleared as it
 * begins and set when it fails.
 */
export function ownDrawings(
  expressions: (() => Promise<void> | undefined) | null,
  arms: (() => Promise<void> | undefined) | null,
  told: { expressions: (error: string | null) => void; arms: (error: string | null) => void },
  message: { expressions: (reason: unknown) => string; arms: (reason: unknown) => string },
): Promise<unknown> {
  told.expressions(null)
  const redraw = optionalDrawing(expressions?.(), (reason) => told.expressions(message.expressions(reason)))
  told.arms(null)
  const gestures = optionalDrawing(arms?.(), (reason) => told.arms(message.arms(reason)))
  return Promise.all([redraw, gestures])
}
