import { FigureError } from '@myriad/figure'
import { currentCopy, formatCurrent } from '../../../i18n/localeCopy'

/** The import tool's own error, which the open figure package has no class for. */
const POSTPROCESS_TIMEOUT = 'psdPostprocessTimeout'

function figureErrorOf(error: unknown): Pick<FigureError, 'code' | 'params' | 'message'> | null {
  if (error instanceof FigureError) return error
  return error instanceof Error && (error as { code?: unknown }).code === POSTPROCESS_TIMEOUT ? (error as FigureError) : null
}

/**
 * A figure error in the site's language; any other error passes through.
 * The player's own errors count as figure errors, and a code the site has no
 * words for keeps the figure's English message.
 */
export function localizeFigureError(error: unknown): unknown {
  const figure = figureErrorOf(error)
  if (!figure) return error
  const words: Readonly<Record<string, unknown>> = currentCopy().merope
  const template = words[figure.code]
  return new Error(typeof template === 'string' ? formatCurrent(template, figure.params) : figure.message, { cause: error })
}
