# Native Android presentation

The APK draws the selected terminal grid and egui chrome in the same swapchain color pass on Vulkan 1.1 or newer. It acquires the swapchain image before drawing and clips terminal instances to the egui viewport. Touch interaction selects the theme family, mode, accent and supported contrast. System mode follows `uiMode`, with dark for unspecified brightness. Rendering pauses with the Activity.

The NativeActivity uses edge-to-edge presentation and derives the safe viewport from system bars, display cutouts and visible IME insets. It uses an inset update only for the measured window extent. Android system-bar icon contrast follows the active Gruvbox palette. While Android is handling Back for the IME, it keeps priority. In-app Back returns to the previous view and keeps remote terminal tabs attached.

The instance negotiates up to Vulkan 1.3 with a minimum requirement of Vulkan 1.1 (`android.hardware.vulkan.version` `0x00401000`) and enables the platform surface extensions. Adapter selection checks the physical device version (>= 1.1), swapchain support, surface usage, formats, FIFO and queue support after surface creation. It prefers a combined graphics/compute/present family; a split graphics and presentation pair uses concurrent image sharing. The renderer automatically selects one of three compatible color-pass backends:

1. **Vulkan 1.3 core Dynamic Rendering** (`vkCmdBeginRendering`) when the negotiated API version is >= 1.3 and `dynamicRendering` is supported.
2. **`VK_KHR_dynamic_rendering`** on Vulkan 1.1/1.2 when advertised (enabling `VK_KHR_create_renderpass2` and `VK_KHR_depth_stencil_resolve` on 1.1).
3. **Portable Vulkan 1.1 `VkRenderPass` + per-image `VkFramebuffer`** when dynamic rendering is unavailable.

The format chooser supports RGBA8 and BGRA8 with the nonlinear sRGB color space. It converts display colors to linear values when clearing an sRGB attachment.

Each of two frame slots owns a command pool, command buffer, acquisition
fence, submission fence and presentation fence. The looper polls acquisition
before recording so every acquired image has independent retirement, including
when command recording or submission fails. Each swapchain image owns its view
and binary present-wait semaphore (plus a `VkFramebuffer` in RenderPass mode).
Frame recording uses legacy barriers and queue submission. The final barrier (or
RenderPass subpass dependency) orders color writes before the present layout
transition. A busy frame schedules a retry.

Creation, swapchain rebuilds and destruction run on a maintenance worker with
exclusive renderer ownership. A single outstanding job and the window
generation prevent late initialization from submitting to a replaced window.
Teardown waits for acquisitions still owned by the renderer, successful
graphics submissions and enqueued presentations before releasing their
resources. An out-of-date or surface-lost present may still enqueue a wait.
An out-of-date acquire leaves its fence unowned. Encoding or submission
failures retire the renderer on the maintenance worker.

The native Vulkan 1.1+ GUI overlay (`app/src/graphics/gui.rs`) uses the same `gpu-allocator` instance and records once per nonempty overlay inside the active color pass (`app/shaders/egui.vert` and `app/shaders/egui.frag`), binding either `PipelineRenderingCreateInfo` or the swapchain `VkRenderPass`. Mesh buffer reuse follows the submission fences for the renderer's draw order. The CPU mirror applies patches to complete images under a 16 MiB texture budget, and the maintenance worker waits for texture users before uploading changed textures. Both `epaint` and `ruserbox-fonts` share a single unified HarfRust and Fontations dependency version.

## Presentation completion

Where the driver offers `VK_EXT_swapchain_maintenance1` (or the KHR alias), its surface extensions and the `swapchainMaintenance1` feature, presentation signals an ordinary fence and each frame slot waits for it before reuse. This is optional. Android 13 (the minimum SDK) and drivers without the extension take the fallback path: each swapchain image's present-wait semaphore is signalled again only after that image has been reacquired (acquisition waits on a fence), and retiring a swapchain after unfenced presents waits for the present queue once (`vkQueueWaitIdle`) before destroying its semaphores. No per-frame idle wait is used. All paths (Vulkan 1.3 fenced/unfenced, Vulkan 1.1 `VK_KHR_dynamic_rendering`, and pure Vulkan 1.1 `VkRenderPass`) run the same host test under Khronos synchronization validation. [Khronos swapchain semaphore reuse](https://docs.vulkan.org/guide/latest/swapchain_semaphore_reuse.html)

The swapchain uses the `IDENTITY` pre-transform when supported and draws in window orientation; the compositor applies display rotation. While the display is rotated Android reports `VK_SUBOPTIMAL_KHR` for that mismatch; the renderer queries the surface once per swapchain and keeps presenting when the extent still matches, and rebuilds otherwise. Pre-rotating every pipeline (terminal and egui) is not implemented; it would save compositor work but needs a device measurement first.

An adapter that cannot run the renderer is reported by name with its first missing requirement (device version below 1.1, no `VK_KHR_swapchain`, no graphics+compute or presenting queue, or no FIFO/sRGB-nonlinear 8-bit format). There is no OpenGL ES fallback.

## Font and compute tests

The font crate uses HarfRust and Fontations over the same `read-fonts` face. Tests cover collection indexes, variation coordinates, cluster fallback, metrics and bounded line, quadratic and cubic contours. The Android NDK adapter resolves system faces by collection index and variation axes. The renderer caches font files and resolved faces separately.

The terminal font profile uses the bundled Hack Nerd Font Mono typeface and a configurable logical size from 10 to 32 points. The viewport applies Android density to the size and reports changed grid dimensions through the PTY service. Each bundled or resolved system face has a stable renderer-local atlas identity. The GPU field uses a fixed unhinted outline scale, so display-size changes can reuse its tiles. [Bundled font and license](../app/fonts/README.md)

Settings configures the Hack Nerd Font Mono logical font size from 10 to 32 in the encrypted `terminal_font` setting. DPI and font size change display geometry and terminal rows and columns while retaining reusable tiles at the fixed field-generation scale.

The Android build compiles and validates the compute, vertex and fragment shaders for Vulkan 1.1 / SPIR-V 1.3 (forward-compatible with Vulkan 1.2 and 1.3). The graphics context owns `gpu-allocator`. A four-layer 1,024 × 1,024 RGBA8 image holds up to 1,024 tiles, with 16 MiB of texels and at most 12 new glyphs per submission. Its CPU fallback font data budget is 64 MiB. HarfRust positions each cluster within its logical cell span and Fontations supplies the contours. CPU preparation runs on the maintenance worker. Compute runs outside the color pass. Legacy barriers order old fragment reads before tile replacement and new writes before fragment sampling. Visible resident glyphs retain their slots until the scene changes, so over-budget scenes can omit glyphs without repeatedly regenerating tiles. Theme changes reuse resident glyphs.

With the Linux `sdf-validation` feature, ten analytical distances (a rectangle with a reverse-wound hole and a zero-length edge) are read back from the production `msdf.comp` output in the terminal atlas; there is no separate oracle pipeline. The production terminal path is exercised with synchronization validation and checks ANSI backgrounds, foreground glyph pixels, atlas updates and the egui overlay across both Vulkan 1.3 dynamic rendering and Vulkan 1.1 render-pass modes. [Test commands](TESTING.md#test-commands)

The multichannel shader selects the closest directed segment in each channel and uses curve endpoint tangents for pseudo-distances. Nonzero winding determines fill. CPU contour preparation splits intersections, drops internal edges and assigns the effective boundary to all RGB channels where geometry changes. Compute then produces a monochrome distance field for that boundary. Color glyphs require a separate renderer. [msdfgen edge selectors](https://github.com/Chlumsky/msdfgen/blob/1874bcf7d9624ccc85b4bc9a85d78116f690f35b/core/edge-selectors.cpp)
