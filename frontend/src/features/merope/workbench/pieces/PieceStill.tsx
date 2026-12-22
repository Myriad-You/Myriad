import type { PointerEvent } from 'react'
import type { StillPlayback, StillPreview } from './still'
import { useEffect, useMemo, useRef, useState } from 'react'
import { cutOf, pickAt, restLayers, shiftPixels } from './still'

interface Props {
  still: StillPlayback
  atlasUrl: string
  preview: StillPreview
  /** Whether a package layer is one of the pieces. */
  pickable: (layer: string) => boolean
  /** The layer clicked on, or null for a click on nothing. */
  onPick: (layer: string | null) => void
  label: string
}

interface Atlas {
  image: HTMLCanvasElement
  context: CanvasRenderingContext2D
}

/** The atlas as a canvas, read back for picking and recolouring; null until it loads. */
function useAtlas(url: string): Atlas | null {
  const [atlas, setAtlas] = useState<{ url: string, atlas: Atlas } | null>(null)
  useEffect(() => {
    if (!url) return
    let cancelled = false
    const image = new Image()
    try {
      if (!/^(?:data|blob):/i.test(url) && typeof window !== 'undefined' && new URL(url, window.location.href).origin !== window.location.origin) {
        image.crossOrigin = 'anonymous'
      }
    } catch {
      // Invalid URL: let the image load path handle it without setting crossOrigin.
    }
    image.decoding = 'async'
    image.onload = () => {
      if (cancelled) return
      const canvas = document.createElement('canvas')
      canvas.width = image.naturalWidth
      canvas.height = image.naturalHeight
      const context = canvas.getContext('2d', { willReadFrequently: true })
      if (!context) return
      context.drawImage(image, 0, 0)
      setAtlas({ url, atlas: { image: canvas, context } })
    }
    image.onerror = () => {
      if (!cancelled) setAtlas(null)
    }
    image.src = url
    return () => {
      cancelled = true
      image.onload = null
      image.onerror = null
    }
  }, [url])
  return atlas?.url === url ? atlas.atlas : null
}

/**
 * The figure at rest, drawn flat from its package, with a draft's pieces hidden or recoloured and
 * the chosen piece lit; a click picks the piece under it.
 */
export function PieceStill({ still, atlasUrl, preview, pickable, onPick, label }: Props) {
  const canvasRef = useRef<HTMLCanvasElement>(null)
  const atlas = useAtlas(atlasUrl)
  const layers = useMemo(() => restLayers(still), [still])
  // Recoloured cuts, kept while their shift stays the same.
  const shifted = useRef(new Map<string, HTMLCanvasElement>())
  useEffect(() => {
    shifted.current.clear()
  }, [atlas])
  useEffect(() => () => {
    shifted.current.clear()
  }, [])

  useEffect(() => {
    const canvas = canvasRef.current
    const context = canvas?.getContext('2d')
    if (!canvas || !context || !atlas) return
    const { width, height } = atlas.image
    const shiftOf = new Map<string, StillPreview['recolor'][number]>()
    for (const entry of preview.recolor) { for (const name of entry.layers) shiftOf.set(name, entry)
}
    const kept = new Map<string, HTMLCanvasElement>()
    const source = (name: string, cut: ReturnType<typeof cutOf>) => {
      const shift = shiftOf.get(name)
      if (!shift) return null
      const key = `${name}\n${shift.hue}\n${shift.saturation}\n${shift.lightness}\n${shift.tint?.color}\n${shift.tint?.strength}`
      let made = shifted.current.get(key)
      if (!made) {
        made = document.createElement('canvas')
        made.width = cut.w
        made.height = cut.h
        const pixels = atlas.context.getImageData(cut.x, cut.y, cut.w, cut.h)
        shiftPixels(pixels.data, shift.hue, shift.saturation, shift.lightness, shift.tint)
        made.getContext('2d')?.putImageData(pixels, 0, 0)
      }
      kept.set(key, made)
      return made
    }
    const draw = (only?: readonly string[]) => {
      for (const layer of layers) {
        if (preview.hidden.includes(layer.name) || (only && !only.includes(layer.name))) continue
        const cut = cutOf(layer, width, height)
        const own = source(layer.name, cut)
        if (own) context.drawImage(own, layer.x, layer.y, layer.w, layer.h)
        else context.drawImage(atlas.image, cut.x, cut.y, cut.w, cut.h, layer.x, layer.y, layer.w, layer.h)
      }
    }
    context.clearRect(0, 0, canvas.width, canvas.height)
    draw()
    if (preview.selected.length > 0) {
      // Everything else fades back; the chosen piece is drawn again on top, whole.
      context.save()
      context.globalCompositeOperation = 'source-atop'
      context.fillStyle = 'rgba(255, 255, 255, 0.6)'
      context.fillRect(0, 0, canvas.width, canvas.height)
      context.restore()
      draw(preview.selected)
    }
    shifted.current = kept
  }, [atlas, layers, preview])

  const pick = (event: PointerEvent<HTMLCanvasElement>) => {
    const canvas = canvasRef.current
    if (!canvas || !atlas) return
    const box = canvas.getBoundingClientRect()
    if (box.width <= 0 || box.height <= 0) return
    const px = ((event.clientX - box.left) / box.width) * canvas.width
    const py = ((event.clientY - box.top) / box.height) * canvas.height
    const alphaAt = (x: number, y: number) => atlas.context.getImageData(x, y, 1, 1).data[3]
    onPick(pickAt(layers, px, py, { width: atlas.image.width, height: atlas.image.height, alphaAt }, pickable, preview.hidden))
  }

  return (
    <canvas
      ref={canvasRef}
      className="merope-pieces__still"
      width={Math.round(still.pixelCanvas.width)}
      height={Math.round(still.pixelCanvas.height)}
      role="img"
      aria-label={label}
      onPointerUp={pick}
    />
  )
}
