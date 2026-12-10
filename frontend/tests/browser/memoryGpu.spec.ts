import { writeFile } from 'node:fs/promises'
import { expect, test } from '@playwright/test'

const empty = { Buffer: 0, Texture: 0, Program: 0, Shader: 0, VertexArray: 0 }
const noBytes = { buffers: 0, textures: 0 }

test.describe.configure({ timeout: 90_000 })

test.beforeEach(async ({ page }) => {
  // The site's standard animation level on the runners (Linux) and Apple-silicon Macs, whatever their cores and memory
  // (an Intel Mac is read as low-end and gets the light level): her light is put out in the reduced levels.
  await page.addInitScript(() => {
    Object.defineProperties(navigator, {
      hardwareConcurrency: { get: () => 16 },
      deviceMemory: { get: () => 8 },
    })
    localStorage.setItem('animation-preference', 'standard')
  })
  await page.goto('/memoryGpu.html')
  await page.waitForFunction(() => Boolean(window.memoryGpu))
  // Each measurement plays a rig the figure's rig tools postprocess from its synthetic PSD. The public figure has none
  // (only stand-ins that fail with rigToolsAbsent); these run where the closed figure bundle is in figure/.
  test.skip(await page.evaluate(() => window.memoryGpu.rigToolsAbsent), 'needs the closed figure bundle (scripts/figure-closed.sh): it measures a rig postprocessed by the rig tools')
})

for (const failure of ['', 'upload', 'constructor']) {
  test(`WebGL resources balance across repeated ${failure || 'successful'} loads`, async ({ page }) => {
    const result = await page.evaluate(f => window.memoryGpu.gpuCycles(5, f), failure)
    expect(result.rejected).toBe(failure ? 5 : 0)
    expect(result.unchanged).toBe(true)
    expect(result.glError).toBe(0)
    expect(result.final).toEqual(empty)
    expect(result.finalBytes).toEqual(noBytes)
    for (const snapshot of result.snapshots) {
      if ('active' in snapshot) {
        expect(snapshot.afterReplacement).toEqual(snapshot.active)
        expect(snapshot.afterReplacementBytes).toEqual(snapshot.activeBytes)
      }
      else {
        expect(snapshot).toEqual(empty)
      }
    }
  })
}

test('repeated glass and avatar lifecycles release DOM and GPU resources across engines', async ({ page }, testInfo) => {
  const samples = []
  for (let batch = 0; batch < 4; batch++) {
    const result = await page.evaluate(async () => {
      const glass = await window.memoryGpu.glassCycles(20)
      for (let i = 0; i < 5; i++) {
        await window.memoryGpu.mountCharacter()
        window.memoryGpu.unmountCharacter()
      }
      return { glass, resources: window.memoryGpu.characterResources(), canvases: document.querySelectorAll('canvas').length, rigs: document.querySelectorAll('.merope-rig').length }
    })
    if (result.glass.supported) {
      expect(result.glass.largestMap).toBeGreaterThan(0)
    }
    else {
      expect(result.glass.largestMap).toBe(0)
      expect(result.glass.fallbackStyle).toContain('blur(')
    }
    expect(result.glass.filters).toBe(0)
    expect(result.canvases).toBe(0)
    expect(result.rigs).toBe(0)
    expect(result.resources.counts).toEqual(empty)
    expect(result.resources.bytes).toEqual(noBytes)
    samples.push(result)
  }
  const path = testInfo.outputPath('dom-gpu-release.json')
  await writeFile(path, JSON.stringify(samples, null, 2))
  await testInfo.attach('dom-gpu-release', { path, contentType: 'application/json' })
})

test('4096px atlas replacement bounds estimated upload bytes and releases them', async ({ page, browserName }, testInfo) => {
  const result = await page.evaluate(() => window.memoryGpu.gpuCycles(3, '', 4096))
  const atlasBytes = 4096 * 4096 * 4
  // Iris draw keeps one RGBA eye-mask target the size of the backing store.
  // Replacement may hold both atlases plus that mask, but not a third atlas.
  const maskBytes = result.drawingBufferBytes
  // Her light (the closed figure lights her from her first frame) copies the frame into a texture of its own, given
  // all its mip levels at once: at least the backing store's bytes, and less than a third more for its mips.
  const lightBytes = result.peakBytes.stored
  expect(result.renderer.maxTextureSize).toBeGreaterThanOrEqual(4096)
  expect(result.glError).toBe(0)
  expect(result.final).toEqual(empty)
  expect(result.finalBytes).toEqual(noBytes)
  expect(maskBytes).toBeGreaterThan(0)
  expect(maskBytes).toBeLessThan(atlasBytes)
  expect(lightBytes).toBeGreaterThanOrEqual(maskBytes)
  expect(lightBytes).toBeLessThan(maskBytes * 4 / 3 + 64)
  expect(result.peakBytes.textures).toBe(2 * atlasBytes + maskBytes + lightBytes)
  let steadyBuffers = 0
  for (const snapshot of result.snapshots) {
    if (!('active' in snapshot)) continue
    expect(snapshot.activeBytes.textures).toBe(atlasBytes + maskBytes + lightBytes)
    expect(snapshot.afterReplacementBytes).toEqual(snapshot.activeBytes)
    steadyBuffers = Math.max(steadyBuffers, snapshot.activeBytes.buffers)
  }
  expect(steadyBuffers).toBeGreaterThan(0)
  expect(result.peakBytes.buffers).toBeLessThanOrEqual(steadyBuffers * 2)
  const path = testInfo.outputPath('atlas-upload-estimates.json')
  await writeFile(path, JSON.stringify({ browserName, ...result }, null, 2))
  await testInfo.attach('atlas-upload-estimates', { path, contentType: 'application/json' })
})

test('Chromium-only collected heap stabilizes after repeated lifecycles', async ({ page, browserName }, testInfo) => {
  test.skip(browserName !== 'chromium', 'CDP heap collection is Chromium-only; WebKit is covered by DOM and GL release checks')
  test.setTimeout(90_000)
  const cdp = await page.context().newCDPSession(page)
  const samples = []
  for (let batch = 0; batch < 4; batch++) {
    const gpu = await page.evaluate(() => window.memoryGpu.gpuCycles(5))
    expect(gpu.final).toEqual(empty)
    const glass = await page.evaluate(() => window.memoryGpu.glassCycles(20))
    expect(glass.largestMap).toBeGreaterThan(0)
    expect(glass.filters).toBe(0)
    expect(glass.canvases).toBe(0)
    await page.evaluate(async () => {
      for (let i = 0; i < 5; i++) {
        await window.memoryGpu.mountCharacter()
        window.memoryGpu.unmountCharacter()
      }
    })
    await cdp.send('HeapProfiler.collectGarbage')
    samples.push({ heap: await cdp.send('Runtime.getHeapUsage'), dom: await cdp.send('Memory.getDOMCounters') })
  }
  const path = testInfo.outputPath('chromium-collected-heap.json')
  await writeFile(path, JSON.stringify(samples, null, 2))
  await testInfo.attach('memory-samples', { path, contentType: 'application/json' })
  expect(samples[3].dom.nodes).toBeLessThanOrEqual(samples[1].dom.nodes + 5)
  expect(samples[3].dom.jsEventListeners).toBe(samples[1].dom.jsEventListeners)
  // A broad retained-growth guard after warm-up, not a platform-independent heap budget.
  expect(samples[3].heap.usedSize - samples[1].heap.usedSize).toBeLessThan(1024 * 1024)
})

test('the character as the site mounts it is drawn in her light, and lets the light\'s copy go on unmount', async ({ page }) => {
  await page.evaluate(() => window.memoryGpu.mountCharacter())
  const start = await page.evaluate(() => window.memoryGpu.ticks())
  await expect.poll(() => page.evaluate(() => window.memoryGpu.ticks())).toBeGreaterThan(start + 2)
  // Only a stage drawn in a light copies its frame (texStorage2D, with mips) for the light to read.
  const shown = await page.evaluate(() => window.memoryGpu.characterResources())
  expect(shown.stored).toBeGreaterThan(0)
  await page.evaluate(() => window.memoryGpu.unmountCharacter())
  const final = await page.evaluate(() => window.memoryGpu.characterResources())
  expect(final.stored).toBe(0)
  expect(final.bytes).toEqual(noBytes)
})

test.describe('in the reduced animation level', () => {
  // Reduced motion (the site's lowest level, exlight) from before the page loads: the site reads it as it starts, and
  // follows it changing from when the character mounts.
  test.use({ reducedMotion: 'reduce' })

  test('her light is out and its copy never made; back at standard she is lit as made, and reduced again lets the copy go', async ({ page }) => {
    const made = await page.evaluate(() => window.memoryGpu.madeLight())
    expect(made.rimStrength).toBeGreaterThan(0)
    const settle = async () => {
      const start = await page.evaluate(() => window.memoryGpu.ticks())
      await expect.poll(() => page.evaluate(() => window.memoryGpu.ticks())).toBeGreaterThan(start + 2)
    }
    await page.evaluate(() => window.memoryGpu.mountCharacter())
    await settle()
    expect((await page.evaluate(() => window.memoryGpu.characterLight()))!.rimStrength).toBe(0)
    // Its peak, not just now: a copy made for a frame and let go would show here.
    expect((await page.evaluate(() => window.memoryGpu.characterResources())).storedPeak).toBe(0)
    // Back to the standard level: the light the figure made her in, at once.
    await page.emulateMedia({ reducedMotion: 'no-preference' })
    await expect.poll(async () => (await page.evaluate(() => window.memoryGpu.characterResources())).stored).toBeGreaterThan(0)
    const lit = (await page.evaluate(() => window.memoryGpu.characterLight()))!
    for (const [name, value] of Object.entries(made)) {
      if (typeof value === 'number') expect(lit[name as keyof typeof lit] as number, name).toBeCloseTo(value, 9)
      else expect(lit[name as keyof typeof lit], name).toEqual(value)
    }
    // Reduced again: out, and its copy let go at the next frame drawn.
    await page.emulateMedia({ reducedMotion: 'reduce' })
    await expect.poll(async () => (await page.evaluate(() => window.memoryGpu.characterResources())).stored).toBe(0)
    expect((await page.evaluate(() => window.memoryGpu.characterLight()))!.rimStrength).toBe(0)
    await page.evaluate(() => window.memoryGpu.unmountCharacter())
    expect((await page.evaluate(() => window.memoryGpu.characterResources())).bytes).toEqual(noBytes)
  })
})

test('the mounted character stops offscreen, resumes, recovers context loss and stops on unmount', async ({ page }, testInfo) => {
  await page.evaluate(() => window.memoryGpu.mountCharacter())
  const start = await page.evaluate(() => window.memoryGpu.ticks())
  await expect.poll(() => page.evaluate(() => window.memoryGpu.ticks())).toBeGreaterThan(start + 2)
  await page.evaluate(() => window.memoryGpu.offscreen(true))
  // Allow delivery of the real IntersectionObserver before observing inactivity.
  await page.waitForTimeout(150)
  const hidden = await page.evaluate(() => window.memoryGpu.ticks())
  await page.waitForTimeout(150)
  expect(await page.evaluate(() => window.memoryGpu.ticks())).toBe(hidden)
  await page.evaluate(() => window.memoryGpu.offscreen(false))
  await expect.poll(() => page.evaluate(() => window.memoryGpu.ticks())).toBeGreaterThan(hidden + 2)
  await page.evaluate(() => {
    const canvas = document.querySelector('canvas')!
    canvas.setAttribute('data-old-context', 'true')
    canvas.getContext('webgl2')!.getExtension('WEBGL_lose_context')!.loseContext()
  })
  await expect(page.locator('canvas[data-old-context]')).toHaveCount(0)
  await expect(page.locator('.merope-rig.is-ready')).toHaveCount(1)
  const recovered = await page.evaluate(() => window.memoryGpu.characterResources())
  expect(recovered.contexts).toBe(2)
  expect(recovered.counts.Texture).toBeGreaterThan(0)
  await page.evaluate(() => window.memoryGpu.unmountCharacter())
  const stopped = await page.evaluate(() => window.memoryGpu.ticks())
  await page.waitForTimeout(150)
  expect(await page.evaluate(() => window.memoryGpu.ticks())).toBe(stopped)
  await expect(page.locator('canvas')).toHaveCount(0)
  const final = await page.evaluate(() => window.memoryGpu.characterResources())
  expect(final.counts).toEqual(empty)
  expect(final.bytes).toEqual(noBytes)
  const path = testInfo.outputPath('context-recovery-release.json')
  await writeFile(path, JSON.stringify({ recovered, final }, null, 2))
  await testInfo.attach('context-recovery-release', { path, contentType: 'application/json' })
})
