import assert from 'node:assert/strict'
import { createRequire } from 'node:module'
import { it } from 'node:test'
import { compileFunction } from 'node:vm'
import { currentCopy } from '../../../i18n/localeCopy'

const require = createRequire(import.meta.url)
const { build } = createRequire(import.meta.resolve('tsx/package.json'))('esbuild')
const { createElement } = require('react') as typeof import('react')
const { renderToStaticMarkup } = require('react-dom/server') as typeof import('react-dom/server')

const PORTRAIT = '/media/assets/a/b.png'

type Preflight = (file: File, onStage: () => void, signal?: AbortSignal, options?: { aiExpressions?: boolean, armVariants?: boolean, redrawOwnFace?: readonly string[], makeFiner?: boolean }) => Promise<unknown>
interface Handed { onPreflightRigPsd: Preflight }

/** What React looks for on a component itself. */
const OF_REACT = /^(?:prototype|displayName|contextTypes|childContextTypes|getDerivedStateFromProps)$/

/** A module whose every export is `make()`, but for the ones `given`; Node's reading of a default import, the module itself, is its default. */
function standIn(given: Record<string, unknown> = {}, make: () => unknown = () => () => null) {
  const made: Record<string, unknown> = {}
  return new Proxy((given.default ?? (() => null)) as () => unknown, {
    get: (_, key) => typeof key === 'symbol' || OF_REACT.test(key) ? undefined : key in given ? given[key] : (made[key] ??= make()),
  })
}

/**
 * The workbench itself, with everything it is made of stood in for: what it
 * hands the rig panel, and what it calls the asset pipeline with.
 */
async function workbench() {
  const bundle = await build({
    entryPoints: [new URL('./SiteMotionWorkbench.tsx', import.meta.url).pathname],
    bundle: true,
    write: false,
    platform: 'node',
    format: 'cjs',
    jsx: 'automatic',
    plugins: [{
      name: 'alone',
      setup(builder: { onResolve: (options: { filter: RegExp }, resolve: (args: { path: string, kind: string }) => { path: string, external: boolean } | null) => void }) {
        builder.onResolve({ filter: /.*/ }, ({ path, kind }) => kind === 'entry-point' ? null : { path, external: true })
      },
    }],
  })
  const preflights: unknown[][] = []
  const handed: Handed[] = []
  const { agentPersona, errors, merope, common } = currentCopy()
  const nothing = () => {}
  const parts: Record<string, unknown> = {
    '../../../contexts/I18nContext': { useI18n: () => ({ t: { agentPersona, errors, merope, common }, locale: 'en-US', format: (text: string) => text }) },
    '../../../components/tour/tourEngine': { subscribeTour: () => nothing, getTourSnapshot: () => ({ active: false }) },
    './Anime25DWorkbench': standIn({ default: (props: Handed) => {
      handed.push(props)
      return null
    } }),
    '../assets/pipeline': standIn({ preflightRigPsdAsset: async (...given: unknown[]) => preflights.push(given) }),
    './useSiteFace': { useSiteFace: () => ({ rigManifest: null, rigAssetId: null, manifestRef: { current: null }, portraitUrl: PORTRAIT, generationFingerprint: 'print-1', setRigManifest: nothing, setRigAssetId: nothing, loadFace: nothing }) },
    './usePersonaWardrobe': { usePersonaWardrobe: () => ({ personaSnapshot: null, structuredPersona: null, visualIdentity: null, wardrobeItems: [], activeOutfitId: null, managingOutfitId: null, generating: false }) },
    './portraitUploads': { portraitUploads: () => ({}) },
    './useFullBodyStage': { useFullBodyStage: () => ({ sets: [], staged: null, stagedId: null, stage: nothing }) },
    './useAiExpressions': { useAiExpressions: () => ({ ready: [], drawing: false, references: () => ['cry'] }) },
    './useArmVariants': { useArmVariants: () => ({ ready: [], drawing: false, references: () => ['wave'] }) },
  }
  const module = { exports: {} as { default: (props: { mood: number, activity: string }) => null } }
  compileFunction(bundle.outputFiles[0].text, ['require', 'module', 'exports'])((path: string) => {
    if (path in parts) return parts[path]
    if (/^react(?:-dom)?(?:\/|$)/.test(path)) return require(path)
    // The other hooks say nothing of what they hold.
    return /\/use[A-Z]\w*$/.test(path) ? standIn({}, () => () => ({})) : standIn()
  }, module, module.exports)
  renderToStaticMarkup(createElement(module.exports.default, { mood: 0, activity: 'idle' }))
  assert.equal(handed.length, 1, 'the rig panel is there')
  return { preflight: handed[0].onPreflightRigPsd, preflights }
}

it('what the rig panel asks of a preflight is what the asset pipeline is asked', async () => {
  const { preflight, preflights } = await workbench()
  const file = new File([new Uint8Array([1])], 'bust.psd')
  const onStage = () => {}
  const { signal } = new AbortController()
  await preflight(file, onStage, signal, { aiExpressions: true, armVariants: true, redrawOwnFace: ['smileAh'] })
  await preflight(file, onStage, signal, { aiExpressions: false, armVariants: false, makeFiner: true })
  assert.deepEqual(preflights, [
    [file, PORTRAIT, onStage, 'print-1', signal, ['cry'], ['wave'], ['smileAh'], undefined],
    [file, PORTRAIT, onStage, 'print-1', signal, [], [], undefined, true],
  ])
})
