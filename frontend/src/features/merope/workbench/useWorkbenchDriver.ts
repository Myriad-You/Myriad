import type { Anime25DDriver } from '@myriad/figure/workbench'
import type { RefObject } from 'react'
import type { RigCharacterHandle } from '../character/RigCharacter'
import { PreviewMotionScope, WORKBENCH_DRIVER } from '@myriad/figure/workbench'
import { useEffect, useRef, useState } from 'react'

/**
 * The hand-set driver behind the motion tab. Writes go straight to the
 * preview rig inside its own motion scope; nothing reaches the live runtime.
 */
export function useWorkbenchDriver(
  characterRef: RefObject<RigCharacterHandle | null>,
  /** The motion tab is open over a playable rig. */
  inspecting: boolean,
  /** Changes when the portrait does, so a new rig takes the current driver. */
  source: string,
) {
  const [driver, setDriver] = useState<Anime25DDriver>({ ...WORKBENCH_DRIVER })
  const driverRef = useRef(driver)
  const syncedDriverRef = useRef(false)
  const previewScopeRef = useRef<PreviewMotionScope | null>(null)
  if (previewScopeRef.current === null) {
    previewScopeRef.current = new PreviewMotionScope()
  }
  driverRef.current = driver

  const writePreview = (write: (rig: RigCharacterHandle) => void) => {
    const scope = previewScopeRef.current
    const rig = characterRef.current
    if (!scope) return
    scope.take()
    if (!rig) return
    rig.setMotionPolicy(scope.policy())
    write(rig)
  }

  useEffect(() => {
    syncedDriverRef.current = false
  }, [source])

  useEffect(() => {
    if (!inspecting) return undefined
    const sync = () => {
      // Without a snapshot the rig is not made yet.
      if (syncedDriverRef.current || !characterRef.current?.debugSnapshot()) return
      syncedDriverRef.current = true
      writePreview((rig) => rig.replaceDriver(driverRef.current))
    }
    sync()
    const timer = window.setInterval(sync, 200)
    return () => window.clearInterval(timer)
  }, [characterRef, inspecting])

  const applyDriver = (next: Anime25DDriver) => {
    setDriver(next)
    writePreview((rig) => rig.replaceDriver(next))
  }

  const patchDriver = (partial: Partial<Anime25DDriver>) => {
    const next = { ...driver, ...partial }
    setDriver(next)
    writePreview((rig) => rig.setDriver(partial))
  }

  const applyPreset = (partial: Partial<Anime25DDriver>) => {
    applyDriver({
      ...WORKBENCH_DRIVER,
      ...partial,
      torsoBreath: false,
      hairWind: false,
      idleSway: false,
      talking: false,
      followPointer: false,
    })
  }

  const resetPose = () => {
    applyDriver({ ...WORKBENCH_DRIVER })
  }

  return { driver, applyDriver, patchDriver, applyPreset, resetPose }
}

export type WorkbenchDriver = ReturnType<typeof useWorkbenchDriver>
