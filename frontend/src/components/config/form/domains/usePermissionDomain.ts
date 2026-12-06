import type { PermissionDraft } from '../permissionValues'
import {
  fetchPermissionsConfig,
  updatePermissionsConfig,
} from '../../../../services/configApi'
import {
  permissionPatch,
  permissionValues,
  resetPermissions,
} from '../permissionValues'
import { useConfigDomain } from '../useConfigDomain'

export function usePermissionDomain(messages: {
  loadConfigFailed: string
  permissionsSaveFailed: string
}) {
  return useConfigDomain<PermissionDraft | null>({
    id: 'permissions',
    sections: ['permissions'],
    // The page waits for the load; nothing is shown or saved before it.
    initial: null,
    load: async () => {
      const response = await fetchPermissionsConfig()
      if (!response.success || !response.config)
        throw new Error(messages.loadConfigFailed)
      return {
        values: permissionValues(response.config),
        defaults: response.defaults && permissionValues(response.defaults),
      }
    },
    persist: async (draft, saved) => {
      if (!draft) throw new Error(messages.loadConfigFailed)
      const patch = permissionPatch(draft.values, saved?.values)
      if (Object.keys(patch).length === 0) return draft
      const response = await updatePermissionsConfig(patch)
      if (!response.success)
        throw new Error(response.message || messages.permissionsSaveFailed)
      return draft
    },
    reset: resetPermissions,
    effects: () => [
      {
        id: 'grants',
        run: async () => {
          const { TappRuntime } =
            await import('../../../../tapp/runtime/TappRuntime')
          await TappRuntime.getInstance().refreshPermissionGrants()
        },
      },
    ],
  })
}
