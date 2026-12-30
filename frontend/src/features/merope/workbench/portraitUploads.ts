import type { OutfitFigure, WardrobeItem } from '../persona/wardrobe'
import type { CharaFigure } from './charaPackage'
import { MeropeApiError, uploadFullBodyPortrait, uploadOutfitChara, uploadOutfitPortrait, uploadSitePortrait } from '../api'
import { notifyFaceUpdated } from '../events/updates'
import { isFullBodyItem } from '../persona/wardrobe'
import { requestUprightCheck } from './uprightRequests'
import { reportMeropeError } from './workbenchShared'

interface Workbench {
  loadFace: () => Promise<unknown>
  reload: () => Promise<unknown>
  voidSticker: () => void
  applyVisualFromPortrait: (url: string) => Promise<unknown>
  addOutfit: (item: WardrobeItem, options: { wear: boolean }) => Promise<unknown>
  deleteOutfit: (id: string) => Promise<unknown>
  fillOutfit: (id: string, figure: OutfitFigure) => void
  manage: (id: string) => void
}

/**
 * The owner's own pictures put in place, each with what it was seen to need
 * redrawn upright; a redraw taken goes where its upload went.
 */
export function portraitUploads(workbench: Workbench) {
  /** A new master portrait for the worn outfit is in. */
  const adoptPortrait = async (url: string) => {
    reportMeropeError('')
    await workbench.loadFace()
    await workbench.reload()
    workbench.voidSticker()
    try {
      await workbench.applyVisualFromPortrait(url)
    } catch {
      await workbench.loadFace()
    }
    notifyFaceUpdated()
  }

  return {
    /** The owner uploaded a new master portrait for the worn outfit. */
    adoptUploadedPortrait: adoptPortrait,
    /** A bust set's picture redrawn upright, taken. */
    takeUprightBust: async (outfit: WardrobeItem, worn: boolean, file: File) => {
      if (worn) {
        const { portraitUrl } = await uploadSitePortrait(file)
        await adoptPortrait(portraitUrl)
        return
      }
      await uploadOutfitPortrait(outfit.id, file)
      await workbench.reload()
    },
    /** A new set made from the owner's own picture instead of a generated one. */
    createOutfitFromUpload: async (item: WardrobeItem, file: File) => {
      // Added without being worn: a bust keeps the master portrait it has.
      await workbench.addOutfit(item, { wear: false })
      let uprightReasons
      try {
        ;({ uprightReasons } = isFullBodyItem(item)
          ? await uploadFullBodyPortrait(item.id, file)
          : await uploadOutfitPortrait(item.id, file))
      } catch (reason) {
        // A picture not taken (one refused as not an illustration among them)
        // leaves no empty set behind.
        await workbench.deleteOutfit(item.id).catch(() => undefined)
        throw reason
      }
      await workbench.reload()
      requestUprightCheck(item.id, uprightReasons)
      workbench.manage(item.id)
    },
    /** A new set made of a finished figure brought in, not worn. */
    createOutfitFromChara: async (item: WardrobeItem, figure: CharaFigure) => {
      await workbench.addOutfit(item, { wear: false })
      let filled
      try {
        filled = await uploadOutfitChara(item.id, figure)
      } catch (reason) {
        // A figure not taken leaves no empty set behind; a set filled meanwhile, elsewhere, stays.
        const taken = reason instanceof MeropeApiError && reason.code === 'chara_outfit_taken'
        if (!taken) await workbench.deleteOutfit(item.id).catch(() => undefined)
        throw reason
      }
      workbench.fillOutfit(item.id, filled)
      // It is in, whether or not the persona can be read again now.
      await workbench.reload().catch(() => undefined)
      workbench.manage(item.id)
    },
  }
}
