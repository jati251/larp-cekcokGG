export type Values = Record<string, string>
export type Language =
  | 'en'
  | 'zh-CN'
  | 'zh-TW'
  | 'es'
  | 'pt-BR'
  | 'fr'
  | 'de'
  | 'ru'
  | 'it'
  | 'pl'
  | 'tr'
  | 'ko'
export type Tab = 'Play' | 'Setup' | 'Settings' | 'Runtimes' | 'Mods'
export type ProcessKind = 'play' | 'shaders' | 'profile'
export type SettingsTab = 'graphics' | 'upscaling' | 'keybinds' | 'game' | 'advanced'
export type SprintMode = 'click' | 'hold' | 'tap' | 'holda'
export type PromptStyle = 'auto' | 'keys' | 'xbox' | 'playstation'
export type AutoCenterMode = 'auto' | 'off' | 'on'
export type LogFilter = 'all' | 'game' | 'shaders'
export type PresetId = 'cekcok' | 'vice' | 'ember' | 'obsidian' | 'paper' | 'zinc' | 'chalk' | 'ink'
export type BackendPresetId = 'cekcok' | 'vice' | 'ember' | 'obsidian' | 'paper' | 'zinc' | 'chalk'

export interface Paths {
  gameDir: string
  larpExe: string
  dataDir: string
  cacheDir: string
  bindings: string
  shaderReplace: string
  modsDir: string
}

export interface LaunchOptions {
  console: string
  consolePreset: string
  sunShadows: string
  treeLod: number | null
  resolution: string
  skipIntro: boolean
  streamBudget: number | null
  cardBudget: number | null
  keptMipsMb: number | null
  ultimateEdition: boolean
  viceCityPack: boolean
  dlssPreset: string
  dlssInt8: string
  rt: string
  mipBias: number | null
  subrenderWorkers: number
  lazyPipelines: boolean
  prepareMode: string
  perfOverlay: boolean
  hidePipelineBanner: boolean
  autoMinimize: boolean
  gameLanguage: string
  ultrawide: boolean
  disableNativeMods: boolean
  allowTearing: boolean
  vsync: boolean
  asyncCompute: boolean
  weatherFix: boolean
  rainFix: boolean
  gpuCrashDiagnostics: boolean
  dsInput: string
  dsTriggers: boolean
  dsTriggerStrength: string
  dsLightbar: string
  dsHaptics: boolean
  dstorageCacheGb: number | null
  useMfgUnlocker: boolean
  mfgUnlocker: string
}

export interface Theme {
  preset: string
  colors: Values
}

export interface SettingsProfile {
  launch: LaunchOptions
  settings: Values
}

export interface Config {
  paths: Paths
  launch: LaunchOptions
  activeProfile: string
  profiles: Record<string, SettingsProfile>
  theme: Theme
  language: Language
  rememberWindowState: boolean
}

export interface Definition {
  key: string
  label: string
  description: string
  choices: string[]
  defaultDetail: string | null
  advanced: boolean
  launchOnly: boolean
}

export interface Bootstrap {
  appVersion: string
  config: Config
  configPath: string
  defaultLaunch: LaunchOptions
  definitions: Definition[]
  notice: string | null
}

export interface UpdateInfo {
  currentVersion: string
  latestVersion: string
  updateAvailable: boolean
  releaseName: string
  releaseUrl: string
  notes: string
  assetUrl: string | null
  assetSize: number | null
  checksumsUrl: string | null
  source?: string
}

export interface UpdateProgress {
  stage: string
  message: string
  bytes: number
  total: number | null
}

export interface Hardware {
  gpu: string | null
  arch?: string
  vramBytes: number | null
  sharedVramBytes?: number | null
  ramBytes?: number | null
  vendorId?: number | null
  isUma?: boolean
  logicalCores: number
  os: string
  driver?: string | null
  driverVersion?: string | null
}

export interface ProcessStatus {
  kind: ProcessKind
  active: boolean
  message: string
  done: number | null
  total: number | null
  failed: boolean
}

export interface LogLine {
  source: string
  text: string
}

export interface StoredLogLine extends LogLine {
  category: 'game' | 'shaders'
  timestamp: string
}

export interface Package {
  id: string
  title: string
  detail: string
  folder: string
  status: 'Verified' | 'Installed' | 'Missing'
  missing: string[]
  mismatched: string[]
}

export interface RuntimeProgress {
  id: string
  message: string
  bytes: number
  total: number | null
}

export interface PathCheckState {
  state: 'ok' | 'missing' | 'optional' | 'error'
  detail: string
}

export interface ShaderStats {
  translated: number | null
  total: number | null
  cached: number | null
  pipelines: number | null
}

export interface LiveTelemetry {
  startedAt: number | null
  fps: number | null
  frameMs: number | null
}

export interface Bindings {
  sensitivity: number
  nativeAim: boolean
  aimSensitivity: number
  invertY: boolean
  menuMouse: boolean
  prompts: PromptStyle
  keyboardDriving: boolean
  vehicleAutoCenter: AutoCenterMode
  nativeActions: boolean
  autoPadLayout: boolean
  wheelWeaponSwitch: boolean
  sprintMode: SprintMode
  keys: Record<string, string[]>
}

export interface BindingsPayload {
  path: string
  exists: boolean
  source?: unknown
  bindings: Bindings | null
  error?: string | null
}

export interface ModFolder {
  path: string
  exists: boolean
  default: boolean
  fromEnv: boolean
}

export interface ModEntry {
  name: string
  path: string
  folder: string
  kind: string
  enabled: boolean
  size: number
  conflict: boolean
  shadowed: boolean
  viaViceHook: boolean
}

export interface ViseItem {
  name: string
  enabled: boolean
  size: number
  conflict: boolean
}

export interface Vise {
  dir: string
  enabled: boolean
  canToggle: boolean
  pluginsDir: string
  scriptsDir: string
  watch: boolean
  plugins: ViseItem[]
  scripts: ViseItem[]
}

export interface ModList {
  folders: ModFolder[]
  mods: ModEntry[]
  vise: Vise | null
  noMods: boolean
  warnings: string[]
}

export interface SetupCheck {
  id: string
  title: string
  status: 'ok' | 'warn' | 'bad' | 'info'
  detail: string
  fix?: string | null
  admin: boolean
  reboot: boolean
}

export interface SaveSource {
  dataDir: string
  label: string
  slots: number
  newest: number
}
