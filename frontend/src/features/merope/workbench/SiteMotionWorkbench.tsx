import type { UpperBodyVisualIdentityKey } from '../../../components/agent/onboarding/onboardingTypes'
import type { RigCharacterHandle } from '../character/RigCharacter'
import type { TurnArchiveUse, TurnKeyformsBeside, TurnKeyformsStatus } from '../turnKeyformsApi'
import type { StoredPoseCorrections } from './poseCorrectionPackage'
import { isAnime25DPlayback } from '@myriad/figure/anime25drig'
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { createPortal } from 'react-dom'
import { activityKey, moodBand } from '../../../components/agent/meropeVitals'
import AgentMindPanel from '../../../components/agent/mind/AgentMindPanel'
import { genderFromProfile } from '../../../components/agent/onboarding/onboardingTypes'
import PersonaIdentityView from '../../../components/agent/onboarding/ui/PersonaIdentityView'
import PersonaImportPanel from '../../../components/agent/onboarding/ui/PersonaImportPanel'
import VisualIdentityView from '../../../components/agent/onboarding/ui/VisualIdentityView'
import { SettingTitleTag } from '../../../components/settings'
import {
  getTourSnapshot,
  subscribeTour,
} from '../../../components/tour/tourEngine'
import { useI18n } from '../../../contexts/I18nContext'
import { agentService } from '../../../services/agent'
import { siteMediaUrl } from '../../../utils/siteMediaUrl'
import {
  saveFullBodyPoseCorrections,
  saveRigPoseCorrections,
} from '../api'
import { commitRigPsdAsset, preflightRigPsdAsset } from '../assets/pipeline'
import RigCharacter from '../character/RigCharacter'
import { notifyFaceUpdated } from '../events/updates'
import { useRigPreviewMotionLifecycle } from '../motion/useRigMotionLifecycle'
import { applyOutfit, isFullBodyItem, sortWardrobe, wardrobeItemLabel } from '../persona/wardrobe'
import { decomposeWithTurnKeyforms, resumeTurnKeyforms } from '../turnKeyformsApi'
import Anime25DWorkbench from './Anime25DWorkbench'
import FieldHistory from './FieldHistory'
import { FullBodyStageSwitch } from './FullBodyStageSwitch'
import { stagedMovingPartsSearch } from './movingPartsSearch'
import { OutfitDetail } from './OutfitDetail'
import OutfitWardrobe from './OutfitWardrobe'
import PersonaFieldHistory from './PersonaFieldHistory'
import PersonaZoneField from './PersonaZoneField'
import { PiecesPanel } from './pieces/PiecesPanel'
import { portraitUploads } from './portraitUploads'
import { activeRigMode } from './rigMode'
import { useAddressee } from './useAddressee'
import { useAiExpressions } from './useAiExpressions'
import { useArmVariants } from './useArmVariants'
import { useFullBodyStage } from './useFullBodyStage'
import { usePersonaRestore } from './usePersonaRestore'
import { usePersonaWardrobe } from './usePersonaWardrobe'
import { useSeeThroughToken } from './useSeeThroughToken'
import { generationPending, useServerGeneration } from './useServerGeneration'
import { useSiteFace } from './useSiteFace'
import { useStickerAvatar } from './useStickerAvatar'
import VisualHistory from './VisualHistory'
import { wardrobeOverview } from './wardrobeOverview'
import { WorkbenchOverview } from './WorkbenchOverview'
import { downloadPicture, toMeropeActivity } from './workbenchShared'
import './merope.css'
import './merope-motion-home.css'

interface Props {
  mood: number
  arousal?: number
  activity: string
}

export default function SiteMotionWorkbench({
  mood,
  arousal,
  activity,
}: Props) {
  const { t, locale, format } = useI18n()
  const o = t.agentPersona.onboarding
  const personaTouring = useSyncExternalStore(
    subscribeTour,
    () =>
      getTourSnapshot().active &&
      getTourSnapshot().tourId === 'config-persona-owner',
    () => false,
  )
  const face = useSiteFace(t.merope.loadFailed)
  const {
    rigManifest,
    setRigManifest,
    rigAssetId,
    setRigAssetId,
    manifestRef,
    portraitUrl,
    generationFingerprint,
    loadFace,
  } = face
  const sticker = useStickerAvatar(portraitUrl, t.merope.avatarFailed)
  const persona = usePersonaWardrobe({ face, onPortraitReplaced: sticker.voided })
  const {
    personaSnapshot,
    structuredPersona,
    visualIdentity,
    wardrobeItems,
    activeOutfitId,
    managingOutfitId,
    setManagingOutfitId,
    generating,
  } = persona
  // An avatar the server is still generating shows as being made, and is taken up when done.
  const avatarRunning = useServerGeneration(!sticker.busy && generationPending(personaSnapshot?.avatarGeneration), persona.reload, () => sticker.adopt(persona.personaSnapshot?.avatarAssetId ?? null))
  const restore = usePersonaRestore({
    persona: personaSnapshot,
    setPersona: persona.setPersonaSnapshot,
    reload: persona.reload,
    loadFace,
  })
  const addressee = useAddressee(
    persona.setPersonaSnapshot,
    t.errors.addresseeSaveFailed,
  )
  const seeThrough = useSeeThroughToken(t.merope.seeThroughStatusFailed)
  const aiExpressions = useAiExpressions(portraitUrl)
  const armVariants = useArmVariants(portraitUrl)
  // The stage plays the worn bust, or any full-body set in the wardrobe.
  const fullBody = useFullBodyStage(wardrobeItems, persona.activeFullBodyId)
  const staged = fullBody.staged
  const managingId = personaTouring ? null : managingOutfitId
  const [studioHost, setStudioHost] = useState<HTMLDivElement | null>(null)
  const [importingPersona, setImportingPersona] = useState(false)
  const rigCharacterRef = useRef<RigCharacterHandle>(null)
  useRigPreviewMotionLifecycle(rigCharacterRef, {
    mood,
    arousal,
    activity: toMeropeActivity(activity),
  })
  const visualLabels: Record<UpperBodyVisualIdentityKey, string> = {
    faceDesign: o.visualFaceDesign,
    eyeDesign: o.visualEyeDesign,
    hairShape: o.visualHairShape,
    hairLayerPlan: o.visualHairLayers,
    upperBodySilhouette: o.visualUpperBodySilhouette,
    outfitConstruction: o.visualOutfitConstruction,
    sleeveArmDesign: o.visualSleeveArmDesign,
    materialPlan: o.visualMaterialPlan,
    heroAccessory: o.visualHeroAccessory,
    paletteHint: o.visualPalette,
    motif: o.visualMotif,
  }

  // The persona as first loaded seeds every panel that edits it.
  const { adopt, forget } = persona
  const { hydrate: hydrateAddressee } = addressee
  const { setUrl: setStickerUrl } = sticker
  useEffect(() => {
    let cancelled = false
    void agentService
      .getPersona()
      .then((loaded) => {
        if (cancelled) return
        adopt(loaded)
        hydrateAddressee(loaded)
        setStickerUrl(loaded?.avatarAssetId ?? null)
      })
      .catch(() => {
        if (cancelled) return
        forget()
        hydrateAddressee(null)
        setStickerUrl(null)
      })
    return () => {
      cancelled = true
    }
  }, [adopt, forget, hydrateAddressee, setStickerUrl])

  const { references: expressionReferences } = aiExpressions
  const { references: armVariantReferences } = armVariants
  const preflightRigPsd = useCallback(
    async (
      file: File,
      onStage: NonNullable<Parameters<typeof preflightRigPsdAsset>[2]>,
      signal?: AbortSignal,
      options?: { aiExpressions?: boolean; armVariants?: boolean },
    ) => {
      if (!portraitUrl) throw new Error(t.merope.assetNeedsPortrait)
      return preflightRigPsdAsset(
        file,
        portraitUrl,
        onStage,
        generationFingerprint || undefined,
        signal,
        // The redrawn expressions and gesture arms belong to the enhanced rig only.
        options?.aiExpressions ? expressionReferences() : [],
        options?.armVariants ? armVariantReferences() : [],
      )
    },
    [armVariantReferences, expressionReferences, generationFingerprint, portraitUrl, t.merope.assetNeedsPortrait],
  )

  const decomposeRigPsd = useCallback(async (
    onStatus: (status: TurnKeyformsStatus) => void,
    signal: AbortSignal,
    fromArchive?: TurnArchiveUse,
    // The bust keys its head alone: no parts to choose.
    _parts?: unknown,
    beside?: TurnKeyformsBeside,
  ) => {
    if (!portraitUrl) throw new Error(t.merope.assetNeedsPortrait)
    return decomposeWithTurnKeyforms(
      { sourceMasterAssetId: portraitUrl, sourceGenerationFingerprint: generationFingerprint || undefined },
      { fromArchive, beside, onStatus, signal },
    )
  }, [generationFingerprint, portraitUrl, t.merope.assetNeedsPortrait])

  // The bust's split the server has that this page did not start (still running, or ended with no page there), picked up.
  const resumeRigPsd = useCallback((onStatus: (status: TurnKeyformsStatus) => void, signal: AbortSignal) =>
    resumeTurnKeyforms({ sourceMasterAssetId: portraitUrl ?? '', sourceGenerationFingerprint: generationFingerprint || undefined }, { onStatus, signal }),
  [generationFingerprint, portraitUrl])

  // Split once, as a job the page picks up again after a reload (resumeRigPsd).
  const decomposePlainRigPsd = useCallback(async (signal: AbortSignal, onStatus: (status: TurnKeyformsStatus) => void, beside?: TurnKeyformsBeside) => {
    if (!portraitUrl) throw new Error(t.merope.assetNeedsPortrait)
    return decomposeWithTurnKeyforms(
      { sourceMasterAssetId: portraitUrl, sourceGenerationFingerprint: generationFingerprint || undefined },
      { plain: true, beside, onStatus, signal },
    )
  }, [generationFingerprint, portraitUrl, t.merope.assetNeedsPortrait])

  const { reload } = persona
  const commitRigPsd = useCallback(
    async (
      preflight: Parameters<typeof commitRigPsdAsset>[0],
      onStage: NonNullable<Parameters<typeof commitRigPsdAsset>[1]>,
    ) => {
      const imported = await commitRigPsdAsset(preflight, onStage)
      setRigManifest(imported.manifest)
      await reload()
      await loadFace()
      notifyFaceUpdated()
      return {
        partCount: imported.partCount,
        score: imported.report.score,
      }
    },
    [loadFace, reload, setRigManifest],
  )

  const { setWardrobeItems } = persona
  const savePoseCorrections = useCallback(async (corrections: StoredPoseCorrections) => {
    if (!rigAssetId || !rigManifest) throw new Error(t.merope.poseCorrection.failed)
    const saved = await saveRigPoseCorrections(rigAssetId, corrections)
    notifyFaceUpdated()
    // A late save must not replace a newer portrait/outfit displayed meanwhile.
    if (manifestRef.current !== rigManifest) return
    setRigManifest(saved.manifest)
    setRigAssetId(saved.assetId)
    setWardrobeItems(items => items.map(item => item.id === activeOutfitId ? { ...item, rigAssetId: saved.assetId } : item))
  }, [rigAssetId, rigManifest, activeOutfitId, manifestRef, setRigAssetId, setRigManifest, setWardrobeItems, t.merope.poseCorrection.failed])

  const stagedSet = staged
    ? (fullBody.sets.find((item) => item.id === fullBody.stagedId) ?? null)
    : null
  const wornItem = wardrobeItems.find((item) => item.id === activeOutfitId)
  const wornLabel = wornItem
    ? wardrobeItemLabel(wornItem, o.clothingStyle, t.merope.wardrobeDefault)
    : t.merope.wardrobeDefault
  const saveFullBodyCorrections = async (corrections: StoredPoseCorrections) => {
    const assetId = staged?.assetId
    if (!stagedSet || !assetId) throw new Error(t.merope.poseCorrection.conflict)
    await saveFullBodyPoseCorrections(stagedSet.id, assetId, corrections)
    // The set now names its new package; the stage loads it.
    await reload()
  }

  const { adoptUploadedPortrait, takeUprightBust, createOutfitFromUpload } = portraitUploads({
    loadFace,
    reload,
    voidSticker: sticker.voided,
    applyVisualFromPortrait: persona.applyVisualFromPortrait,
    addOutfit: persona.addOutfit,
    deleteOutfit: persona.deleteOutfit,
    manage: persona.setManagingOutfitId,
  })

  // The figure on the stage moves, the bust or a staged full body.
  const stageManifest = staged ? staged.manifest : rigManifest
  const motionEnabled = Boolean(
    stageManifest?.anime25dPlayback &&
    isAnime25DPlayback(stageManifest.anime25dPlayback) &&
    stageManifest.textures[0]?.url,
  )

  const portraitStage = (
    <div
      className={`merope-motion-asset__preview${staged ? ' merope-motion-asset__preview--full-body' : ''}`}
    >
      {portraitUrl ? (
        <img
          className={`merope-motion-asset__still${motionEnabled ? ' is-behind' : ''}`}
          src={siteMediaUrl(staged?.portraitUrl ?? portraitUrl)}
          alt={t.merope.visualTitle}
        />
      ) : (
        <p className="merope-motion-asset__empty">{t.merope.assetEmpty}</p>
      )}
      <div ref={setStudioHost} className="merope-motion-asset__live" />
    </div>
  )

  const visualIdentityView = (
    show: 'character' | 'outfit',
  ) =>
    visualIdentity ? (
      <VisualIdentityView
        identity={visualIdentity}
        labels={visualLabels}
        characterTitle={t.merope.visualFixedTitle}
        outfitTitle={t.merope.visualOutfitTitle}
        show={show}
        editLabel={o.editVisual}
        cancelLabel={o.cancelEdit}
        saveLabel={o.doneEditing}
        busy={generating}
        onIdentity={(next) => void persona.saveCharacter(next)}
        historyLabel={t.merope.personaHistory}
        renderHistory={(close) => (
          <VisualHistory
            profile={personaSnapshot?.visualProfile}
            identity={visualIdentity}
            labels={visualLabels}
            busy={generating}
            onIdentity={(next) => void persona.saveCharacter(next)}
            onKey={(key, value) => void restore.restoreVisual(key, value)}
            onClose={close}
          />
        )}
      />
    ) : null

  const overviewCard = (
    <WorkbenchOverview
      persona={personaSnapshot}
      status={{
        name: personaSnapshot?.name.trim() || '—',
        mood: o.mood[moodBand(mood, arousal)],
        activity: o.activity[activityKey(activity)],
      }}
      rows={[
        {
          key: 'wardrobe',
          label: t.merope.wardrobeTitle,
          value: wardrobeOverview(
            sortWardrobe(wardrobeItems),
            activeOutfitId,
            t.merope,
            o.clothingStyle,
            format,
            locale,
          ),
        },
        ...(structuredPersona?.summary.trim()
          ? [
              {
                key: 'summary',
                label: t.merope.overviewSummary,
                value: structuredPersona.summary.trim(),
              },
            ]
          : []),
      ]}
      sticker={{ ...sticker, busy: sticker.busy || avatarRunning }}
      hasPortrait={Boolean(portraitUrl)}
      addressee={addressee}
      renderNameHistory={(close) => (
        <FieldHistory
          fields={['name']}
          busy={generating}
          display={(entry) =>
            typeof entry.value === 'string' ? entry.value : null
          }
          canRestore={(entry) =>
            typeof entry.value === 'string' &&
            entry.value.trim() !== '' &&
            entry.value.trim() !== personaSnapshot?.name.trim()
          }
          onRestore={(entry) => {
            if (typeof entry.value === 'string') {
              void restore.restoreName(entry.value)
            }
          }}
          onClose={close}
        />
      )}
    />
  )

  // With a persona already, the import box opens from the page title.
  const importFolded = Boolean(structuredPersona) && !importingPersona
  const personaCard = (
    <div className="merope-motion-persona">
      {importFolded ? null : (
        <PersonaImportPanel
          appearance="settings"
          name={personaSnapshot?.name.trim() || 'Arael'}
          disabled={generating}
          onImported={async (next) => {
            await persona.saveStructuredPersona(next, { resetVisual: true })
            setImportingPersona(false)
          }}
        />
      )}
      {structuredPersona ? (
        <PersonaIdentityView
          persona={structuredPersona}
          labels={{
            temperament: o.fieldTemperament,
            likes: o.fieldLikes,
            drives: o.fieldDrives,
            socialStyle: o.fieldSocial,
            speechStyle: o.fieldVoice,
            summary: o.fieldSummary,
          }}
          editLabel={o.editPersona}
          cancelLabel={o.cancelEdit}
          saveLabel={o.doneEditing}
          groupLabel={t.merope.personaGroup}
          onPersona={(next) => void persona.saveStructuredPersona(next)}
          historyLabel={t.merope.personaHistory}
          renderHistory={(field, close) => (
            <PersonaFieldHistory
              field={field}
              persona={structuredPersona}
              busy={generating}
              onPersona={(next) => void persona.saveStructuredPersona(next)}
              onClose={close}
            />
          )}
        />
      ) : (
        <p className="merope-motion-home__help">{t.merope.personaEmpty}</p>
      )}
      {personaSnapshot ? (
        <PersonaZoneField
          persona={personaSnapshot}
          busy={generating}
          onSaved={(zone) =>
            persona.setPersonaSnapshot((current) =>
              current ? { ...current, zone } : current,
            )
          }
        />
      ) : null}
    </div>
  )

  const closetCard = (
    <div className="merope-wardrobe__visual">
    <OutfitWardrobe
      identity={visualIdentity}
      gender={genderFromProfile(personaSnapshot?.visualProfile)}
      language={
        typeof personaSnapshot?.visualProfile?.language === 'string'
          ? (personaSnapshot.visualProfile.language as string)
          : locale
      }
      items={wardrobeItems}
      activeId={activeOutfitId}
      activeFullBodyId={persona.activeFullBodyId}
      portraitUrl={portraitUrl}
      busy={generating}
      filling={generating && !visualIdentity}
      hasPortrait={Boolean(portraitUrl)}
      onFillFromPortrait={() => void persona.fillVisualFromPortrait()}
      onManage={async (item) => {
        setManagingOutfitId(item.id)
      }}
      onDelete={persona.deleteOutfit}
      onCreated={persona.createOutfit}
      onUpload={createOutfitFromUpload}
    />
    {visualIdentityView('character')}
    </div>
  )

  const managingOutfit = wardrobeItems.find(
    (item) => item.id === managingId,
  )
  const wearingManaged = managingOutfit?.id === activeOutfitId
  // A full body is worn apart from the bust.
  const wearingNow =
    managingOutfit && isFullBodyItem(managingOutfit)
      ? managingOutfit.id === persona.activeFullBodyId
      : wearingManaged
  const managingReference = managingOutfit?.referenceOutfitId
    ? wardrobeItems.find((item) => item.id === managingOutfit.referenceOutfitId)
    : undefined
  const outfitCard = managingOutfit ? (
    <OutfitDetail
      outfit={managingOutfit}
      wearing={wearingNow}
      reference={
        !managingOutfit.referenceOutfitId
          ? t.merope.fullBody.referenceNoneNote
          : managingReference &&
              (managingReference.portraitAssetId ||
                managingReference.id === activeOutfitId)
            ? format(t.merope.fullBody.referenceOf, {
                name: wardrobeItemLabel(
                  managingReference,
                  o.clothingStyle,
                  t.merope.wardrobeDefault,
                ),
              })
            : t.merope.fullBody.referenceGone
      }
      identity={
        visualIdentity ? applyOutfit(visualIdentity, managingOutfit) : null
      }
      picture={
        managingOutfit.portraitAssetId || (wearingManaged ? portraitUrl : null)
      }
      generating={generating}
      canDress={Boolean(visualIdentity)}
      visualLabels={visualLabels}
      onBack={() => setManagingOutfitId(null)}
      onRename={persona.renameOutfit}
      onWear={() => persona.wearOutfit(managingOutfit)}
      onGenerate={() => void persona.generatePortrait(managingOutfit)}
      onDownload={(url) => void downloadPicture(siteMediaUrl(url))}
      seeThroughTokenConfigured={seeThrough.configured}
      onSaveSeeThroughToken={seeThrough.save}
      // The server wrote the set's picture or rig.
      onFullBodyChanged={() => void persona.reload()}
      onUploaded={adoptUploadedPortrait}
      onTakeUpright={(file) => takeUprightBust(managingOutfit, wearingManaged, file)}
      onDesign={(next) => void persona.saveOutfitDesign(managingOutfit.id, next)}
    />
  ) : null

  const studio = (
    <section
      className="merope-motion-home merope-motion-home--settings"
      aria-label={t.merope.portraitGroup}
    >
      <div className="merope-motion-home__studio">
        <div className="merope-motion-home__stage">
          <RigCharacter
            ref={rigCharacterRef}
            activity={toMeropeActivity(activity)}
            fallbackUrl={staged ? staged.portraitUrl : portraitUrl}
            manifest={stageManifest}
            mood={mood}
            manualControl
          />
        </div>
      </div>
    </section>
  )

  return (
    <div className="merope-motion-page">
      <aside
        className="merope-motion-page__stage"
        aria-label={t.merope.visualTitle}
        data-tour="config-persona-portrait"
      >
        {portraitStage}
      </aside>
      <div className="merope-motion-page__settings">
        <Anime25DWorkbench
          overviewLead={overviewCard}
          personaLead={personaCard}
          personaTitleExtra={
            structuredPersona ? (
              <SettingTitleTag
                disabled={generating}
                onClick={() => setImportingPersona((open) => !open)}
              >
                {importingPersona ? t.common.cancel : o.importPersona}
              </SettingTitleTag>
            ) : null
          }
          mindLead={<AgentMindPanel />}
          wardrobeLead={closetCard}
          outfitLead={outfitCard}
          outfitRig={wearingManaged}
          outfitPieces={rigManifest && rigAssetId ? (
            <PiecesPanel slot={{ kind: 'bust' }} manifest={rigManifest} assetId={rigAssetId} onChanged={async () => { await loadFace(); await reload(); notifyFaceUpdated() }} />
          ) : null}
          characterRef={rigCharacterRef}
          sourceMasterAssetId={portraitUrl || ''}
          sourceGenerationFingerprint={generationFingerprint || undefined}
          seeThroughTokenConfigured={seeThrough.configured}
          onSaveSeeThroughToken={seeThrough.save}
          onDecomposeRigPsd={decomposeRigPsd}
          onResumeRigPsd={resumeRigPsd}
          onDecomposePlainPsd={decomposePlainRigPsd}
          onPreflightRigPsd={preflightRigPsd}
          onCommitRigPsd={commitRigPsd}
          aiExpressions={aiExpressions.ready}
          onGenerateAiExpressions={portraitUrl ? aiExpressions.generate : undefined}
          aiExpressionsReady={aiExpressions.ready.length > 0}
          aiExpressionsDrawing={aiExpressions.drawing}
          awaitAiExpressions={aiExpressions.settled}
          onGenerateArmVariants={portraitUrl ? armVariants.generate : undefined}
          armVariantsReady={armVariants.ready}
          armVariantsDrawing={armVariants.drawing}
          awaitArmVariants={armVariants.settled}
          activeRigMode={activeRigMode(rigManifest, portraitUrl)}
          motionEnabled={motionEnabled}
          stageSwitch={
            fullBody.sets.length > 0 ? (
              <FullBodyStageSwitch
                sets={fullBody.sets}
                stagedId={fullBody.stagedId}
                onChange={fullBody.stage}
              />
            ) : null
          }
          stageKey={staged ? (fullBody.stagedId ?? '') : 'bust'}
          // Corrections follow the figure on stage: the worn bust or a full body.
          correctionPlayback={staged ? (staged.manifest.anime25dPlayback ?? null) : (rigManifest?.anime25dPlayback ?? null)}
          correctionAssetId={staged ? staged.assetId : rigAssetId}
          correctionTarget={stagedSet
            ? format(t.merope.poseCorrection.targetFullBody, { name: wardrobeItemLabel(stagedSet, o.clothingStyle) })
            : format(t.merope.poseCorrection.targetBust, { name: wornLabel })}
          onSavePoseCorrections={stagedSet ? saveFullBodyCorrections : savePoseCorrections}
          movingParts={stagedMovingPartsSearch(
            staged ? staged.manifest : rigManifest,
            staged ? staged.assetId : rigAssetId,
            stagedSet?.id,
            // The set or the bust now names the package the search saved.
            async () => { await loadFace(); await reload(); notifyFaceUpdated() },
          )}
        />
      </div>
      {portraitUrl && motionEnabled && studioHost
        ? createPortal(studio, studioHost)
        : null}
    </div>
  )
}
