// Dev-only browser preview mock for running the Launcher UI in a plain browser
// (e.g. inside `ui-viewer:watch`) without a Tauri desktop host.
// Stripped completely from production builds via `import.meta.env.DEV`.

import pkg from '../package.json'
import type { BindingsPayload, Bootstrap, Hardware, LaunchOptions, Package, SetupCheck, Values } from './types'

if (import.meta.env.DEV && !('__TAURI_INTERNALS__' in window)) {
  const defaultLaunch: LaunchOptions = {
    console: 'series-s',
    consolePreset: 'auto',
    sunShadows: 'off',
    treeLod: null,
    resolution: '2560x1440',
    skipIntro: true,
    streamBudget: null,
    cardBudget: null,
    keptMipsMb: null,
    ultimateEdition: false,
    viceCityPack: false,
    dlssPreset: 'default',
    dlssInt8: 'off',
    rt: 'hardware',
    mipBias: null,
    subrenderWorkers: 0,
    lazyPipelines: false,
    prepareMode: 'balanced',
    perfOverlay: false,
    hidePipelineBanner: false,
    autoMinimize: false,
    gameLanguage: 'auto',
    ultrawide: false,
    disableNativeMods: false,
    allowTearing: true,
    vsync: false,
    asyncCompute: true,
    weatherFix: false,
    rainFix: false,
    gpuCrashDiagnostics: false,
    dsInput: 'auto',
    dsTriggers: true,
    dsTriggerStrength: 'strong',
    dsLightbar: 'dynamic',
    dsHaptics: true,
    dstorageCacheGb: null,
    useMfgUnlocker: true,
    mfgUnlocker: '',
  }

  let savedConfig = {
    paths: {
      gameDir: 'C:\\Games\\Grand Theft Auto VI',
      larpExe: 'C:\\Games\\cekcokGG\\cekcokgg.exe',
      dataDir: 'C:\\Games\\cekcokGG\\data',
      cacheDir: 'C:\\Games\\cekcokGG\\cache',
      bindings: 'C:\\Games\\cekcokGG\\data\\bindings.ini',
      shaderReplace: 'C:\\Games\\cekcokGG\\shader-replace',
      modsDir: '',
    },
    launch: { ...defaultLaunch },
    activeProfile: 'Default',
    profiles: {} as Record<string, { launch: LaunchOptions; settings: Values }>,
    theme: { preset: 'cekcok', colors: {} as Values },
    language: 'en' as const,
    rememberWindowState: true,
  }

  let savedValues: Values = {
    display_mode: 'borderless',
    resolution: '2560x1440',
    hdr: 'off',
    frame_rate: '60',
    performance_profile: 'xbox-s',
    upscaler: 'dlss',
    upscaler_mode: 'quality',
    upscaler_sharpening: '0.2',
    upscaler_sharpener: 'rcas',
    ray_reconstruction: 'off',
    frame_generation: 'off',
    frame_generator: 'default',
    reflex: 'on',
    texture_detail: 'full',
    first_person: 'off',
  }

  const bootstrapData: Bootstrap = {
    appVersion: pkg.version,
    config: savedConfig,
    configPath: 'C:\\Users\\Preview\\AppData\\Roaming\\cekcokGG\\launcher-config.json',
    defaultLaunch,
    definitions: [
      { key: 'display_mode', label: 'Window mode', description: 'Borderless fullscreen or windowed.', choices: ['borderless', 'windowed'], defaultDetail: 'borderless', advanced: false, launchOnly: false },
      { key: 'resolution', label: 'Resolution', description: 'Output render resolution.', choices: ['3840x2400', '3840x2160', '2560x1600', '2560x1440', '1920x1200', '1920x1080', '1680x1050', '1664x936', '1600x900', '1280x800', '1280x720'], defaultDetail: '1920x1080', advanced: false, launchOnly: false },
      { key: 'hdr', label: 'HDR10', description: 'High Dynamic Range output (BT.2020 PQ).', choices: ['off', 'on'], defaultDetail: 'off', advanced: false, launchOnly: false },
      { key: 'frame_rate', label: 'Frame-rate cap', description: 'Maximum frame rate.', choices: ['20', '30', '40', '60', '120', '240'], defaultDetail: null, advanced: false, launchOnly: false },
      { key: 'performance_profile', label: 'Performance profile', description: 'Console/performance preset.', choices: ['low', 'xbox-s', 'xbox-x'], defaultDetail: 'xbox-s', advanced: false, launchOnly: false },
      { key: 'upscaler', label: 'Upscaler', description: 'DLSS, FSR, or XeSS.', choices: ['off', 'dlss', 'fsr', 'xess'], defaultDetail: 'dlss', advanced: false, launchOnly: false },
      { key: 'upscaler_mode', label: 'Upscaler mode', description: 'Quality vs performance scaling.', choices: ['native', 'ultra quality', 'quality', 'balanced', 'performance', 'ultra performance'], defaultDetail: 'performance', advanced: false, launchOnly: false },
      { key: 'upscaler_sharpening', label: 'Upscaler sharpening', description: 'Post-upscale sharpening amount.', choices: ['off', '0.1', '0.2', '0.3', '0.4', '0.5', '0.6', '0.7', '0.8', '0.9', '1'], defaultDetail: '0.2', advanced: false, launchOnly: false },
      { key: 'upscaler_sharpener', label: 'DLSS sharpening filter', description: 'RCAS or CAS sharpening.', choices: ['rcas', 'cas'], defaultDetail: 'rcas', advanced: false, launchOnly: false },
      { key: 'ray_reconstruction', label: 'Ray Reconstruction', description: 'AI denoising for ray tracing.', choices: ['off', 'on'], defaultDetail: 'off', advanced: false, launchOnly: false },
      { key: 'frame_generation', label: 'Frame generation', description: 'DLSS / FSR / XeSS Frame Gen.', choices: ['off', '2x', '3x', '4x'], defaultDetail: 'off', advanced: false, launchOnly: false },
      { key: 'frame_generator', label: 'Frame generator', description: 'DLSS, FSR, or XeSS generator backend.', choices: ['dlss', 'fsr', 'xess'], defaultDetail: 'dlss', advanced: false, launchOnly: false },
      { key: 'reflex', label: 'NVIDIA Reflex', description: 'Low-latency mode.', choices: ['off', 'on', 'boost'], defaultDetail: 'on', advanced: false, launchOnly: false },
      { key: 'texture_detail', label: 'Texture detail', description: 'Mip level cap to save VRAM.', choices: ['full', '1 level down', '2 levels down'], defaultDetail: 'full', advanced: false, launchOnly: false },
      { key: 'first_person', label: 'First-Person Mode', description: 'Enables first-person camera (F7 toggles live).', choices: ['off', 'on'], defaultDetail: 'off', advanced: false, launchOnly: false },
      { key: 'motion_blur', label: 'Motion blur', description: 'Camera and object motion blur.', choices: ['off', 'on'], defaultDetail: null, advanced: false, launchOnly: false },
      { key: 'depth_of_field', label: 'Depth of field', description: 'Background blur effect.', choices: ['off', 'on'], defaultDetail: 'on', advanced: false, launchOnly: false },
      { key: 'vignette', label: 'Vignette', description: 'Corner darkening.', choices: ['off', 'on'], defaultDetail: 'on', advanced: false, launchOnly: false },
      { key: 'aim_vignette', label: 'Aim vignette', description: 'Extra vignette when aiming.', choices: ['off', 'on'], defaultDetail: 'on', advanced: false, launchOnly: false },
      { key: 'dark_edges', label: 'Dark edges', description: 'Screen edge gradient.', choices: ['off', 'on'], defaultDetail: 'on', advanced: false, launchOnly: false },
      { key: 'heat_haze', label: 'Heat haze', description: 'Heat shimmer distortion.', choices: ['off', 'on'], defaultDetail: 'on', advanced: false, launchOnly: false },
      { key: 'draw_scale', label: 'Draw distance scale', description: 'Object and grass draw distance.', choices: ['20%', '40%', '60%', '80%', '100%', '120%', '150%'], defaultDetail: '100%', advanced: false, launchOnly: false },
      { key: 'crowd_density', label: 'Crowd density', description: 'Pedestrian density.', choices: ['0%', '25%', '50%', '75%', '100%', '125%', '150%'], defaultDetail: '100%', advanced: false, launchOnly: false },
      { key: 'traffic_density', label: 'Traffic density', description: 'Vehicle density.', choices: ['0%', '25%', '50%', '75%', '100%', '125%', '150%'], defaultDetail: '100%', advanced: false, launchOnly: false },
      { key: 'gamma', label: 'Gamma', description: 'Display brightness curve.', choices: Array.from({ length: 31 }, (_, i) => String(i)), defaultDetail: '15', advanced: false, launchOnly: false },
    ],
    notice: null,
  }

  function detectPreviewGpu(): string {
    try {
      const canvas = document.createElement('canvas')
      const gl = canvas.getContext('webgl2') || canvas.getContext('webgl')
      if (gl) {
        const ext = gl.getExtension('WEBGL_debug_renderer_info')
        if (ext) {
          const raw = String(gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) || '')
          const m = raw.match(/ANGLE \([^,]+,\s*([^,(]+)/i)
          return (m ? m[1] : raw).replace(/\s*Direct3D11.*$/i, '').trim() || 'Browser GPU'
        }
      }
    } catch (_) {}
    return 'Host GPU (Browser Preview)'
  }

  const nav = navigator as Navigator & { deviceMemory?: number }
  const previewGpu = detectPreviewGpu()
  const hardwareData: Hardware = {
    gpu: previewGpu,
    arch: /rtx\s*50/i.test(previewGpu)
      ? 'blackwell'
      : /rtx\s*40/i.test(previewGpu)
        ? 'ada'
        : /rtx\s*30/i.test(previewGpu)
          ? 'ampere'
          : 'unknown',
    vramBytes: 8 * 1024 ** 3,
    sharedVramBytes: null,
    ramBytes: nav.deviceMemory ? nav.deviceMemory * 1024 ** 3 : null,
    vendorId: /nvidia|geforce|rtx|gtx/i.test(previewGpu) ? 0x10de : null,
    isUma: false,
    logicalCores: navigator.hardwareConcurrency || 8,
    os: 'Windows (Browser Preview)',
    driver: '572.42',
  }

  const bindingsData: BindingsPayload = {
    path: savedConfig.paths.bindings,
    exists: true,
    bindings: {
      sensitivity: 0.135,
      nativeAim: true,
      aimSensitivity: 0.0015,
      invertY: false,
      menuMouse: true,
      prompts: 'auto',
      keyboardDriving: true,
      vehicleAutoCenter: 'auto',
      nativeActions: true,
      autoPadLayout: true,
      wheelWeaponSwitch: true,
      sprintMode: 'tap',
      keys: {
        MoveUp: ['W'],
        MoveDown: ['S'],
        MoveLeft: ['A'],
        MoveRight: ['D'],
        X: ['Space'],
        A: ['LShift'],
        LT: ['MouseRight'],
        RT: ['MouseLeft'],
      },
    },
  }

  const runtimesData: Package[] = [
    { id: 'agility', title: 'Direct3D 12 Agility SDK', detail: '1.620.2', folder: 'D3D12', status: 'Verified', missing: [], mismatched: [] },
    { id: 'sdl', title: 'SDL3', detail: '3.4.20', folder: '.', status: 'Verified', missing: [], mismatched: [] },
    { id: 'dlss', title: 'NVIDIA DLSS', detail: '310.9.16', folder: 'dlss', status: 'Verified', missing: [], mismatched: [] },
    { id: 'dlss-rr', title: 'NVIDIA DLSS Ray Reconstruction', detail: '310.9.16', folder: 'dlss', status: 'Verified', missing: [], mismatched: [] },
    { id: 'dlss-latewarp', title: 'NVIDIA Reflex 2 Frame Warp', detail: '310.7', folder: 'dlss', status: 'Verified', missing: [], mismatched: [] },
    { id: 'dlss-int8', title: 'DLSS INT8 Accelerator', detail: '0.4.3-bugfix2', folder: 'dlss-int8', status: 'Verified', missing: [], mismatched: [] },
    { id: 'fsr', title: 'AMD FidelityFX', detail: '2.4.0', folder: 'fsr', status: 'Verified', missing: [], mismatched: [] },
    { id: 'xess', title: 'Intel XeSS', detail: '3.0.2', folder: 'xess', status: 'Verified', missing: [], mismatched: [] },
    { id: 'streamline', title: 'NVIDIA Streamline', detail: '2.14.16', folder: 'streamline', status: 'Verified', missing: [], mismatched: [] },
    { id: 'mfg', title: 'Universal MFG-Unlocker', detail: '1.7.3', folder: 'mfg', status: 'Verified', missing: [], mismatched: [] },
  ]

  const setupChecks: SetupCheck[] = [
    { id: 'gpu', title: 'DirectX 12 Ultimate GPU', status: 'ok', detail: `${hardwareData.gpu ?? 'Detected GPU'} (${hardwareData.logicalCores} threads)`, admin: false, reboot: false },
    { id: 'driver', title: 'GPU Driver Version', status: 'ok', detail: 'Driver up to date (Preview)', admin: false, reboot: false },
    { id: 'pagefile', title: 'Windows Pagefile', status: 'ok', detail: 'System managed', admin: false, reboot: false },
  ]

  let nextCbId = 1
  const callbacks = new Map<number, (data: unknown) => void>()

  const w = window as unknown as Record<string, unknown>
  w.__TAURI_INTERNALS__ = {
    metadata: {
      currentWindow: { label: 'main' },
      currentWebview: { label: 'main', windowLabel: 'main' },
    },
    transformCallback(callback?: (data: unknown) => void) {
      const id = nextCbId++
      if (callback) callbacks.set(id, callback)
      return id
    },
    unregisterCallback(id: number) {
      callbacks.delete(id)
    },
    async invoke(cmd: string, args?: Record<string, unknown>) {
      switch (cmd) {
        case 'bootstrap':
          return bootstrapData
        case 'hardware_info':
          return hardwareData
        case 'load_settings':
          return { ...savedValues }
        case 'save_settings': {
          const changes = (args?.changes as Values) || {}
          savedValues = { ...savedValues, ...changes }
          return { ...savedValues }
        }
        case 'save_config':
          if (args?.config) savedConfig = args.config as typeof savedConfig
          return null
        case 'edit_profile': {
          const cfg = (args?.config as typeof savedConfig | undefined) ?? savedConfig
          const act = args?.action as { kind: string; name?: string } | undefined
          const next = structuredClone(cfg)
          if (act?.kind === 'create' && act.name) {
            next.profiles[next.activeProfile] = { launch: structuredClone(next.launch), settings: { ...savedValues } }
            next.activeProfile = act.name
          } else if (act?.kind === 'rename' && act.name) {
            delete next.profiles[next.activeProfile]
            next.activeProfile = act.name
          } else if (act?.kind === 'select' && act.name) {
            next.profiles[next.activeProfile] = { launch: structuredClone(next.launch), settings: { ...savedValues } }
            const target = next.profiles[act.name]
            if (target) {
              next.launch = structuredClone(target.launch)
              savedValues = { ...target.settings }
            }
            next.activeProfile = act.name
          } else if (act?.kind === 'delete') {
            delete next.profiles[next.activeProfile]
            next.activeProfile = 'Default'
            next.launch = { ...defaultLaunch }
            savedValues = {}
          }
          savedConfig = next
          return [savedConfig, { ...savedValues }]
        }
        case 'export_profile':
          return null
        case 'load_bindings':
        case 'save_bindings':
        case 'reset_bindings':
          return bindingsData
        case 'runtime_status':
        case 'install_runtimes':
        case 'import_runtime':
          return runtimesData
        case 'pc_checks':
          return setupChecks
        case 'find_saves':
          return []
        case 'check_update':
          return {
            currentVersion: pkg.version,
            latestVersion: pkg.version,
            updateAvailable: false,
            releaseName: `cekcokGG v${pkg.version}`,
            releaseUrl: 'https://github.com/jati251/cekcokGG',
            notes: '',
            assetUrl: null,
            assetSize: null,
            checksumsUrl: null,
          }
        case 'plugin:event|listen':
        case 'plugin:event|unlisten':
        case 'plugin:window|is_maximized':
          return false
        default:
          return null
      }
    },
  }
  w.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener() {},
  }
}
