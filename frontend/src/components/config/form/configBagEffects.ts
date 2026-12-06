import type { ConfigEffect } from './configDomain'
import type { Config } from './types'
import { API_URL } from '../../../config'
import { notifyPersonaUpdated } from '../../../features/merope/events/updates'
import { reloadSystemConfig } from '../../../services/configApi'
import { invalidateSpeechStatusCache } from '../../../services/speechApi'
import { deepEqual } from '../../../utils/deepEqual'
import { ISLAND_CONTENT_CHANGED_EVENT } from '../../../utils/islandContent'
import {
  clearDedupCache,
  clearLibraryDataCache,
  invalidatePublicConfigCache,
  invalidateUIConfig,
} from '../../../utils/requestDedup'
import {
  configChangesNeedFooterReload,
  configChangesNeedIslandReload,
  configChangesNeedMetadataReload,
  configChangesNeedPersonaPublicNameRefresh,
  configChangesNeedPlatformsCacheInvalidation,
  configChangesNeedPwaReload,
  configChangesNeedRuntimeReload,
  configChangesNeedSpeechPipelineReload,
  configChangesNeedSpeechStatusRefresh,
  configChangesNeedWallpaperReload,
} from '../uiBagOwnership'

/** What the effects compare: the bag's fields, not its reset defaults. */
export type ConfigBagSnapshot = Pick<
  Config,
  'platforms' | 'ai_config' | 'tripo_config' | 'ui_config'
>

export function configBagEffects(
  next: ConfigBagSnapshot | null,
  previous: ConfigBagSnapshot | null,
): ConfigEffect[] {
  if (!next || !previous) return []
  const effects: ConfigEffect[] = []
  if (configChangesNeedRuntimeReload(next, previous)) {
    effects.push({
      id: 'runtime',
      run: async () => {
        const result = await reloadSystemConfig()
        if (result?.success === false)
          throw new Error(result.message || 'Runtime reload failed')
      },
    })
  }
  if (configChangesNeedWallpaperReload(next, previous)) {
    effects.push({
      id: 'wallpaper',
      run: async () => {
        const { invalidateWallpaperLoadCache } =
          await import('../../../hooks/useWallpaper')
        invalidateWallpaperLoadCache()
        invalidateUIConfig('wallpaperConfigChanged')
      },
    })
  }
  if (configChangesNeedMetadataReload(next, previous)) {
    effects.push({
      id: 'metadata',
      run: async () => {
        clearDedupCache(`${API_URL}/api/config/metadata`)
        const { refreshSiteMetadata } =
          await import('../../../utils/siteMetadata')
        await refreshSiteMetadata()
      },
    })
  }
  if (configChangesNeedFooterReload(next, previous)) {
    effects.push({
      id: 'footer',
      run: () => {
        invalidateUIConfig('footerConfigChanged')
      },
    })
  }
  if (configChangesNeedIslandReload(next, previous)) {
    effects.push({
      id: 'island',
      run: () => {
        invalidateUIConfig(ISLAND_CONTENT_CHANGED_EVENT)
      },
    })
  }
  if (configChangesNeedPwaReload(next, previous)) {
    effects.push({
      id: 'pwa',
      run: async () => {
        invalidateUIConfig()
        const raw = next.ui_config.config_fields.find(
          (field) => field.key === 'pwa_enabled',
        )?.value
        const { applyPwaEnabled } = await import('../../../utils/pwa')
        await applyPwaEnabled(raw !== 'false' && raw !== '0')
      },
    })
  }
  if (configChangesNeedPlatformsCacheInvalidation(next, previous, deepEqual))
    effects.push({ id: 'platforms', run: clearLibraryDataCache })
  const speechPipelineReload = configChangesNeedSpeechPipelineReload(
    next,
    previous,
  )
  if (
    speechPipelineReload ||
    configChangesNeedSpeechStatusRefresh(next, previous)
  ) {
    effects.push({
      id: 'speech',
      after: ['runtime'],
      run: async () => {
        invalidateSpeechStatusCache()
        const { getSpeechPipeline } =
          await import('../../../features/merope/speech/speechPipelineHost')
        // Only a change to her voice cuts off what she is saying now.
        if (speechPipelineReload) getSpeechPipeline().cancel()
        await getSpeechPipeline().refreshStatus()
      },
    })
  }
  if (configChangesNeedPersonaPublicNameRefresh(next, previous)) {
    effects.push({
      id: 'persona-name',
      after: ['runtime'],
      run: () => {
        invalidatePublicConfigCache()
        notifyPersonaUpdated()
      },
    })
  }
  return effects
}
