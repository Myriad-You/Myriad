import assert from 'node:assert/strict'
import test from 'node:test'
import { loadShellNamespace } from '../../../i18n/loadLocale'
import { getDefaultLocale } from '../../../i18n/locales'
import { localizeFigureError } from './figureErrors'

test('the import tool running out of time is said in the site’s language, with the seconds it was given', async () => {
  await loadShellNamespace('merope', getDefaultLocale())
  const error = Object.assign(new Error('Building the figure from the PSD took longer than 240 seconds and was stopped.'), {
    code: 'psdPostprocessTimeout',
    params: { seconds: 240 },
  })
  const said = localizeFigureError(error) as Error
  assert.notEqual(said.message, error.message)
  assert.match(said.message, /240/)
  // The import page takes any message with "timeout" in it for the layer splitting's own.
  assert.doesNotMatch(said.message, /timeout/i)
  assert.equal(said.cause, error)
})

test('another error with a code of its own passes through', () => {
  const error = Object.assign(new Error('no'), { code: 'ENOENT' })
  assert.equal(localizeFigureError(error), error)
})
