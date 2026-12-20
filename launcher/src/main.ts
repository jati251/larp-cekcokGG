import './preview-mock'
import pkg from '../package.json'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { open, save } from '@tauri-apps/plugin-dialog'
import { evaluateConfigFit, fitSignature, isLaunchTrim, trimEdits, type ConfigFit } from './budget'
import {
  createLogRowElement,
  filteredLogs,
  formatPlainLog,
  logFilterCounts,
  renderConsole,
} from './console-view'
import {
  advancedEngineFields,
  advancedGroup,
  advancedGroups,
  advancedOverrideFields,
  controllerStickFields,
  decorationResolution,
  defaultUpscalerMode,
  friendlyDescriptions,
  gameTabLaunchFields,
  gameTabPathKeys,
  graphicsTabFields,
  icons,
  isBinarySwitchDef,
  launchFields,
  pathFields,
  postfxFields,
  segmentedTitleControls,
  settingImpactTags,
  settingsTabs,
  upscalingTabFields,
  worldFields,
  type LaunchFieldMeta,
  type SegmentedOption,
} from './controls'
import { getLanguage, setLanguage, t } from './i18n'
import { renderKeybindsTab } from './keybinds-view'
import { renderModsView } from './mods-view'
import {
  applyThemeToDocument,
  buildThemeForPreset,
  contrastInkForHex,
  CORE_TOKEN_KEYS,
  detectActivePreset,
  formatCssTokensSnippet,
  getPreset,
  hasCustomTokenOverrides,
  isValidHex,
  normalizeHex,
  resolveEffectiveTokens,
} from './palette'
import { drawPaletteDrawer as renderPaletteDrawer } from './palette-drawer'
import {
  drawRuntimeProgress as renderRuntimeProgress,
  renderRuntimes as renderRuntimesView,
  TOTAL_RUNTIME_PACKAGES,
} from './runtimes-view'
import { recommendedPreset as getRecommendedPreset, renderSetup as renderSetupView } from './setup-view'
import type {
  AutoCenterMode,
  Bindings,
  BindingsPayload,
  Bootstrap,
  Config,
  Definition,
  Hardware,
  Language,
  LaunchOptions,
  LiveTelemetry,
  LogFilter,
  LogLine,
  ModList,
  Package,
  PathCheckState,
  Paths,
  PresetId,
  ProcessKind,
  ProcessStatus,
  PromptStyle,
  RuntimeProgress,
  SaveSource,
  SettingsTab,
  SetupCheck,
  ShaderStats,
  SprintMode,
  StoredLogLine,
  Tab,
  UpdateInfo,
  UpdateProgress,
  Values,
} from './types'
import { applyUiScale, syncWindowMaxState, writeUiScale } from './ui-scale'
import {
  baseName,
  compactGpuName,
  domKeyToToken,
  el,
  esc,
  formatBytes,
  formatChoiceLabel,
  formatDuration,
  formatSliderReadout,
  formatTimestamp,
  mouseButtonToToken,
  SHARPENING_STEPS,
} from './utils'
import brandLogoUrl from './assets/logo.png'
import './theme.css'
import './style.css'
import './shell.css'
import './redesign.css'
import './vram-fit.css'

const TABS: { id: Tab; label: string; icon: string }[] = [
  { id: 'Play', label: 'Play', icon: icons.play },
  { id: 'Setup', label: 'PC Setup', icon: icons.setup },
  { id: 'Settings', label: 'Settings', icon: icons.settings },
  { id: 'Mods', label: 'Mods', icon: icons.folder },
  { id: 'Runtimes', label: 'Runtimes', icon: icons.runtimes },
]

const MAX_LOG_LINES = 8000
const app = document.querySelector<HTMLDivElement>('#app')!

/* Application State */
let boot: Bootstrap
let config: Config
let tab: Tab = 'Play'
let hardware: Hardware | undefined
let values: Values = {}
let definitions = new Map<string, Definition>()
let process: ProcessStatus | undefined
let starting = false
let stopping = false
let runtimeBusy = false
let runtimeLoading = false
let runtimeProgress: RuntimeProgress | undefined
let updateInfo: UpdateInfo | undefined
let updateChecking = false
let updateInstalling = false
let updateProgress: UpdateProgress | undefined
let updateDismissed = false
let packages: Package[] = []
let runtimesChecked = false
let runtimeRequest = 0
let settingsRequest = 0
let settingsLoaded = false
let hardwarePending = true
let editingProfile = false
let profileConfirmDelete: string | null = null
let configQueue: Promise<void> = Promise.resolve()
let settingsQueue: Promise<void> = Promise.resolve()
let pendingSettingWrites: Values = {}
let settingFlushTimer: number | undefined
let savingCount = 0
let saveFlashText = ''
let saveFlashTimer: number | undefined
let ready = false
let pathStates: Record<keyof Paths, PathCheckState> = {
  gameDir: { state: 'missing', detail: 'Checking…' },
  larpExe: { state: 'missing', detail: 'Checking…' },
  dataDir: { state: 'missing', detail: 'Checking…' },
  cacheDir: { state: 'missing', detail: 'Checking…' },
  bindings: { state: 'optional', detail: 'Optional' },
  shaderReplace: { state: 'optional', detail: 'Auto' },
  modsDir: { state: 'optional', detail: 'Auto' },
}
type NoticeAction = { label: string; action: string; primary?: boolean }
let notice: { text: string; error: boolean; actions?: NoticeAction[] } | undefined
let logLines: StoredLogLine[] = []
let logFilter: LogFilter = 'all'
let autoScroll = true
let search = ''
let settingsTab: SettingsTab = 'graphics'
let untestedOpen = false
let paletteOpen = false
let tokensOpen = false
let colorSaveTimer: number | undefined
let copyFeedbackTimer: number | undefined
let bindingsState: Bindings | undefined
let bindingsSource: unknown = null
let bindingsPath = ''
let bindingsExists = false
let bindingsLoading = false
let bindingsError: string | undefined
let bindingsSaveTimer: number | undefined
let capturingBind: { action: string; index: number | null } | null = null
let modList: ModList | null = null
let modsLoading = false
let modsBusy: string | null = null
let modsError: string | null = null
let lookKeysOpen = false

let telemetry: LiveTelemetry = { startedAt: null, fps: null, frameMs: null }
let shaderStats: ShaderStats = { translated: null, total: null, cached: null, pipelines: null }
let shaderPipelineSum = 0

/* ============================================================================
 * Domain Helpers
 * ============================================================================ */

function isNvidiaGpu(): boolean {
  return Boolean(hardware?.gpu && /nvidia|geforce|rtx|gtx/i.test(hardware.gpu))
}

function isIntelGpu(): boolean {
  return Boolean(hardware?.gpu && /\bintel\b|\barc\b/i.test(hardware.gpu))
}

function frameGenerationOptions(): SegmentedOption[] {
  const gen = settingValue('frame_generator')
  const xessNonIntel = gen === 'xess' && !isIntelGpu()
  const fsrOnly2x = gen === 'fsr'
  if (!xessNonIntel && !fsrOnly2x) return segmentedTitleControls.frame_generation
  const reason = fsrOnly2x
    ? 'FSR Frame Generation supports 2× only.'
    : 'Intel XeSS Frame Generation runs at 2× on NVIDIA/AMD GPUs (3×/4× require Intel Arc).'
  return segmentedTitleControls.frame_generation.map(opt =>
    opt.value === '3x' || opt.value === '4x' ? { ...opt, disabled: true, title: reason } : opt,
  )
}

function larpRootDir(): string {
  return config.paths.larpExe.replace(/[\\/][^\\/]+$/, '')
}

function isBusyProcess(): boolean {
  return starting || !!process?.active
}

function settingValue(key: string): string {
  return pendingSettingWrites[key] ?? values[key] ?? 'default'
}

function isTitleModified(key: string): boolean {
  return settingValue(key) !== 'default'
}

function isLaunchModified(key: keyof LaunchOptions): boolean {
  return config.launch[key] !== boot.defaultLaunch[key]
}

function dlssFgStackState(): {
  checked: boolean
  dlssReady: boolean
  streamlineReady: boolean
  mfgReady: boolean
  missingIds: string[]
} {
  if (!runtimesChecked || packages.length === 0) {
    return { checked: false, dlssReady: false, streamlineReady: false, mfgReady: false, missingIds: [] }
  }
  const ok = (id: string) => {
    const p = packages.find(pkg => pkg.id === id)
    return !!p && p.status !== 'Missing'
  }
  const dlssReady = ok('dlss')
  const streamlineReady = ok('streamline')
  const mfgReady = ok('mfg')
  const missingIds: string[] = []
  if (!dlssReady) missingIds.push('dlss')
  if (!streamlineReady) missingIds.push('streamline')
  if (!mfgReady) missingIds.push('mfg')
  return { checked: true, dlssReady, streamlineReady, mfgReady, missingIds }
}

interface LaunchBlocker {
  kind: 'paths' | 'setup' | 'runtimes'
  label: string
}

const vramFitStorageKey = 'cekcok.dismissedVramFit'
let dismissedVramSig: string | null = null
try {
  dismissedVramSig = localStorage.getItem(vramFitStorageKey)
} catch {
  /* session only */
}
let lastTrim: { signature: string; dataDir: string; undo: ReturnType<typeof trimEdits>['undo'] } | undefined

function rememberVramDismissal(sig: string | null): void {
  dismissedVramSig = sig
  try {
    if (sig) localStorage.setItem(vramFitStorageKey, sig)
    else localStorage.removeItem(vramFitStorageKey)
  } catch {
    /* session only */
  }
}

function fitValuesMap(): Values {
  return { ...values, ...pendingSettingWrites }
}

function currentFitSignature(): string {
  return fitSignature(hardware, config, fitValuesMap())
}

function currentFit(): ConfigFit {
  const hw = settingsLoaded && !hardwarePending ? hardware : undefined
  if (hw) {
    const key = currentFitSignature()
    if (dismissedVramSig && dismissedVramSig !== key) rememberVramDismissal(null)
    if (lastTrim && (lastTrim.signature !== key || lastTrim.dataDir !== config.paths.dataDir)) {
      lastTrim = undefined
    }
  }
  return evaluateConfigFit(hw, config, fitValuesMap())
}

function formatFitNumber(value: number): string {
  return value.toLocaleString(getLanguage(), { maximumFractionDigits: 2 })
}

function formatReasonText(reason: ConfigFit['reasons'][number]): string {
  return t(
    reason.key,
    ...reason.params.map(param => (Number.isFinite(Number(param)) ? formatFitNumber(Number(param)) : param)),
  )
}

function formatArchLabel(arch?: string): string {
  if (!arch || arch === 'unknown') return ''
  switch (arch) {
    case 'rdna2':
      return 'RDNA 2'
    case 'rdna3':
      return 'RDNA 3'
    case 'rdna4':
      return 'RDNA 4'
    default:
      return arch.toUpperCase()
  }
}

function renderVramFitBarHtml(fit: ConfigFit): string {
  if (!fit.budget_gb) return ''
  const scale = Math.max(fit.estimated_gb, fit.total_vram_gb)
  const percent = (gb: number) => (scale > 0 ? (100 * gb) / scale : 0)
  const shade = (index: number) => `--shade:${[78, 48, 100, 59, 90, 52, 100][index] ?? 80}%`
  const parts = fit.segments
    .map((part, index) => `<i style="width:${percent(part.gb)}%;${shade(index)}"></i>`)
    .join('')
  const legend = fit.segments
    .map(
      (part, index) =>
        `<span style="${shade(index)}">${esc(t(part.labelKey))} <bdi>${esc(formatFitNumber(part.gb))} GB</bdi></span>`,
    )
    .join('')
  return `<div class="fit-meter ${fit.verdict}">
    <div class="fit-summary">
      <strong>${esc(t('Approx. VRAM fit'))}</strong>
      <span>${esc(t('{0} / {1} GB usable', formatFitNumber(fit.estimated_gb), formatFitNumber(fit.budget_gb)))}</span>
    </div>
    <div class="fit-track" aria-hidden="true" style="--limit:${percent(fit.budget_gb)}%">${parts}</div>
    <div class="fit-legend">${legend}</div>
    ${fit.reasons.map(reason => `<div class="fit-reason">${esc(formatReasonText(reason))}</div>`).join('')}
  </div>`
}

function renderVramFitHintHtml(fit: ConfigFit = currentFit()): string {
  if (!fit.budget_gb || dismissedVramSig || (!lastTrim && fit.verdict !== 'over')) return ''
  const over = fit.verdict === 'over'
  return `<div class="fit-hint${over ? ' over' : ''}">
    <span>${esc(over ? formatReasonText(fit.reasons[0]) : t('Graphics settings trimmed.'))}</span>
    ${
      lastTrim
        ? `<button type="button" class="link-btn" data-action="undo-fit">${esc(t('Undo'))}</button>`
        : fit.trim_actions.length
          ? `<button type="button" class="link-btn" data-action="trim-fit">${esc(t('Trim to fit'))}</button>`
          : ''
    }
    <button type="button" class="btn sm ghost icon-only" data-action="dismiss-fit" aria-label="${esc(t('Dismiss'))}">${icons.close}</button>
  </div>`
}

function applyTrimPreset(preset: {
  launch: Partial<Pick<LaunchOptions, 'console' | 'dlssPreset' | 'dlssInt8'>>
  settings: Values
}): void {
  let launchChanged = false
  for (const [key, val] of Object.entries(preset.launch)) {
    if (isLaunchTrim(key as 'console' | 'dlssPreset' | 'dlssInt8')) {
      Object.assign(config.launch, { [key]: val })
      launchChanged = true
    }
  }
  if (preset.launch.console) dropNativeOnSeriesS()
  const settingsEntries = Object.entries(preset.settings)
  for (const [key, val] of settingsEntries) {
    if (val === 'default') delete values[key]
    else values[key] = val
    pendingSettingWrites[key] = val
  }
  if (launchChanged) void saveConfig('VRAM trim').catch(() => undefined)
  if (settingsEntries.length) void flushSettingWrites('VRAM trim')
}

function handleVramFitAction(action: 'trim-fit' | 'undo-fit' | 'dismiss-fit'): void {
  if (!settingsLoaded || hardwarePending || !hardware) return
  const fit = currentFit()
  if (action === 'dismiss-fit') {
    if (fit.verdict === 'over') rememberVramDismissal(currentFitSignature())
    lastTrim = undefined
  } else if (action === 'undo-fit' && lastTrim) {
    const undo = lastTrim.undo
    lastTrim = undefined
    applyTrimPreset(undo)
  } else if (action === 'trim-fit' && fit.verdict === 'over' && fit.trim_actions.length && !lastTrim) {
    const { apply, undo } = trimEdits(config, fitValuesMap(), fit.trim_actions)
    applyTrimPreset(apply)
    lastTrim = { signature: currentFitSignature(), dataDir: config.paths.dataDir, undo }
  }
  if (tab === 'Play') updateQuickGraphics()
  else if (tab === 'Settings') refreshSettingsViewPreservingFocus()
}

function profileEditBlocked(): boolean {
  return editingProfile || isBusyProcess() || stopping || runtimeBusy || Boolean(modsBusy) || Boolean(setupBusy) || updateInstalling
}

function profileLabel(name: string): string {
  if (name === 'Default') return t('Default')
  const automatic = /^Profile ([1-9]\d*)$/.exec(name)
  return automatic ? t('Profile {0}', automatic[1]) : name
}

function renderProfileSelect(id: string): string {
  const names = new Set([config.activeProfile || 'Default', ...Object.keys(config.profiles ?? {})])
  names.delete('Default')
  const ordered = ['Default', ...[...names].sort((a, b) => a.localeCompare(b))]
  return `<div class="select-wrap wide">
    <select id="${id}" class="select-native" data-profile-select aria-label="${esc(t('Settings profile'))}">
      ${ordered
        .map(
          name =>
            `<option value="${esc(name)}"${name === (config.activeProfile || 'Default') ? ' selected' : ''}>${esc(profileLabel(name))}</option>`,
        )
        .join('')}
      <option value="">${esc(t('New profile…'))}</option>
    </select>
    <span class="select-chevron" aria-hidden="true">${icons.chevron}</span>
  </div>`
}

function renderProfileControls(): string {
  const active = config.activeProfile || 'Default'
  const isDefault = active === 'Default' ? ' disabled' : ''
  const confirming = profileConfirmDelete && profileConfirmDelete === active
  return `<fieldset class="profile-controls" id="profile-controls" aria-label="${esc(t('Settings profile'))}">
    <p class="profile-note">
      <label for="settings-profile">${esc(t('Settings profile'))}</label><br>
      <span>${esc(t('Changes save automatically to the selected profile.'))}</span>
    </p>
    <form class="profile-editor" id="new-profile" hidden>
      <input class="input" id="profile-name" maxlength="40" required autocomplete="off" dir="auto"
        aria-label="${esc(t('Profile name'))}" placeholder="${esc(t('Profile name'))}">
      <button type="submit" class="btn sm icon-only primary" aria-label="${esc(t('Save profile'))}" title="${esc(t('Save profile'))}">${icons.check}</button>
      <button type="button" class="btn sm icon-only ghost" data-action="profile-cancel-edit" aria-label="${esc(t('Cancel'))}" title="${esc(t('Cancel'))}">${icons.close}</button>
    </form>
    ${renderProfileSelect('settings-profile')}
    <button type="button" class="btn sm icon-only" data-action="profile-import"
      aria-label="${esc(t('Import profile'))}" title="${esc(t('Import profile'))}">${icons.download}</button>
    <button type="button" class="btn sm icon-only" data-action="profile-export"
      aria-label="${esc(t('Export profile'))}" title="${esc(t('Export profile'))}">${icons.upload}</button>
    <button type="button" class="btn sm icon-only" data-action="profile-rename"
      aria-label="${esc(t('Rename profile'))}" title="${esc(t('Rename profile'))}"${isDefault}>${icons.edit}</button>
    ${
      confirming
        ? `<button type="button" class="btn sm danger" data-action="profile-delete-confirm">${esc(t('Confirm delete'))}</button>
           <button type="button" class="btn sm ghost" data-action="profile-delete-cancel">${esc(t('Cancel'))}</button>`
        : `<button type="button" class="btn sm icon-only" data-action="profile-delete"
             aria-label="${esc(t('Delete profile'))}" title="${esc(t('Delete profile'))}"${isDefault}>${icons.trash}</button>`
    }
  </fieldset>`
}

function refreshProfileControls(): void {
  const play = el('play-profile')
  if (play?.parentElement) play.parentElement.outerHTML = renderProfileSelect('play-profile')
  const bar = el('settings-profile-bar')
  if (bar && !bar.hidden) bar.innerHTML = renderProfileControls()
  updateChrome()
}

function showProfileEditor(kind: 'create' | 'rename'): void {
  const form = el<HTMLFormElement>('new-profile')
  const input = el<HTMLInputElement>('profile-name')
  if (!form || !input || profileEditBlocked()) return
  profileConfirmDelete = null
  form.dataset.kind = kind
  input.setAttribute('aria-label', kind === 'rename' ? t('Rename profile') : t('New profile'))
  form.hidden = false
  input.value = kind === 'rename' ? profileLabel(config.activeProfile || 'Default') : ''
  input.focus()
  input.select()
}

type ProfileAction = { kind: 'create' | 'import' | 'rename' | 'select'; name: string } | { kind: 'delete' }
type ProfileOperation = ProfileAction | { kind: 'export'; path: string }

function profileErrorText(error: unknown): string {
  switch (String(error)) {
    case 'profile-name':
      return t('Use a profile name of 1 to 40 characters.')
    case 'profile-duplicate':
      return t('A profile with that name already exists.')
    case 'invalid-profile':
      return t('Choose a valid profile JSON file up to 256 KiB.')
    case 'profile-data':
      return t('Configure Data Directory in Settings → Game & Paths to save settings.ini.')
    case 'profile-busy':
      return t('Wait for the current task to finish before changing profiles.')
    case 'profile-rollback':
      return t('Could not restore settings.ini. Check your settings before playing.')
    default:
      return t('Could not save the profile.')
  }
}

async function editProfile(action: ProfileOperation): Promise<void> {
  if (profileEditBlocked()) {
    for (const select of document.querySelectorAll<HTMLSelectElement>('[data-profile-select]')) {
      select.value = config.activeProfile || 'Default'
    }
    return
  }
  editingProfile = true
  profileConfirmDelete = null
  updateChrome()
  try {
    await flushSettingWrites()
    if (action.kind === 'export') {
      await invoke<void>('export_profile', { path: action.path, config })
      setNotice(t('Profile exported.'))
      return
    }
    let result: [Config, Values] | undefined
    const run = configQueue.then(async () => {
      result = await invoke<[Config, Values]>('edit_profile', { config, action })
      config = result[0]
    })
    configQueue = run.then(
      () => undefined,
      () => undefined,
    )
    await run
    if (result) {
      const [next, titleSettings] = result
      settingsRequest++
      config = next
      values = titleSettings
      settingsLoaded = true
      lastTrim = undefined
      setNotice()
      renderPane()
    }
  } catch (error) {
    setNotice(action.kind === 'export' ? t('Could not export the profile.') : profileErrorText(error), true)
    el('notice')?.scrollIntoView({ block: 'nearest' })
  } finally {
    for (const select of document.querySelectorAll<HTMLSelectElement>('[data-profile-select]')) {
      select.value = config.activeProfile || 'Default'
    }
    editingProfile = false
    refreshProfileControls()
    const form = el('new-profile')
    if (form && !form.hidden) el('profile-name')?.focus({ preventScroll: true })
    else el(tab === 'Play' ? 'play-profile' : 'settings-profile')?.focus({ preventScroll: true })
  }
}

async function runProfileAction(name: string): Promise<void> {
  if (profileEditBlocked()) return
  const selected = config.activeProfile || 'Default'
  const filters = [{ name: t('Settings profile'), extensions: ['json'] }]
  try {
    switch (name) {
      case 'profile-import': {
        const path = await open({ title: t('Import profile'), filters })
        if (typeof path === 'string') await editProfile({ kind: 'import', name: path })
        break
      }
      case 'profile-export': {
        const filename =
          profileLabel(selected)
            .replace(/[<>:"/\\|?*\x00-\x1f]/g, '-')
            .replace(/[. ]+$/, '') || 'cekcokgg'
        const reserved = /^(?:con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])(?:\.|$)|^launcher-config$/i.test(filename)
        const path = await save({
          title: t('Export profile'),
          defaultPath: `${reserved ? 'cekcokgg-' : ''}${filename}.json`,
          filters,
        })
        if (path && selected === (config.activeProfile || 'Default')) await editProfile({ kind: 'export', path })
        break
      }
      case 'profile-rename':
        showProfileEditor('rename')
        break
      case 'profile-delete':
        if (selected !== 'Default') {
          profileConfirmDelete = selected
          refreshProfileControls()
        }
        break
      case 'profile-delete-cancel':
        profileConfirmDelete = null
        refreshProfileControls()
        break
      case 'profile-delete-confirm':
        profileConfirmDelete = null
        await editProfile({ kind: 'delete' })
        break
      case 'profile-cancel-edit': {
        const form = el('new-profile')
        if (form) form.hidden = true
        for (const select of document.querySelectorAll<HTMLSelectElement>('[data-profile-select]')) {
          select.value = config.activeProfile || 'Default'
        }
        break
      }
    }
  } catch {
    setNotice(name === 'profile-export' ? t('Could not export the profile.') : t('Could not open the profile.'), true)
  }
}

function requiredRuntimeIdsForPc(): string[] {
  const ids = ['agility', 'sdl']
  const up = settingValue('upscaler')
  const fg = settingValue('frame_generation')
  const fgActive = fg !== 'default' && fg !== 'off'
  const gen = settingValue('frame_generator')
  const nvidia = isNvidiaGpu()
  const intel = isIntelGpu()

  if (up === 'dlss' || (nvidia && up === 'auto')) ids.push('dlss')
  if (nvidia && (up === 'dlss' || up === 'auto') && settingValue('ray_reconstruction') !== 'off') {
    ids.push('dlss-rr')
  }
  if (nvidia && config.launch.dlssInt8 !== 'off') {
    ids.push('dlss-int8')
  }
  if (nvidia && fgActive && gen !== 'fsr' && gen !== 'xess') {
    ids.push('streamline')
    if (config.launch.useMfgUnlocker) ids.push('mfg')
  }
  if (up === 'fsr' || (hardware && !nvidia && !intel && up === 'auto') || (fgActive && gen === 'fsr')) {
    ids.push('fsr')
  }
  if (up === 'xess' || (intel && up === 'auto') || (fgActive && gen === 'xess')) {
    ids.push('xess')
  }
  return ids
}

function getLaunchBlockers(): LaunchBlocker[] {
  const blockers: LaunchBlocker[] = []
  if (!ready) {
    blockers.push({ kind: 'paths', label: 'Complete required folder & executable paths' })
  }
  for (const check of setupChecks) {
    if (check.status === 'bad') {
      blockers.push({ kind: 'setup', label: `PC Setup: ${check.title}` })
    }
  }
  if (runtimesChecked && packages.length > 0) {
    for (const id of requiredRuntimeIdsForPc()) {
      const pkg = packages.find(p => p.id === id)
      if (!pkg || pkg.status !== 'Verified') {
        blockers.push({
          kind: 'runtimes',
          label: `Runtime: ${pkg?.title ?? id} (${pkg?.status === 'Installed' ? 'hash mismatch' : 'missing'})`,
        })
      }
    }
  }
  return blockers
}

function renderPlayGuardBannerInner(): string {
  if (!ready || isBusyProcess()) return ''
  const blockers = getLaunchBlockers().filter(b => b.kind !== 'paths')
  if (blockers.length === 0) return ''
  const hasSetup = blockers.some(b => b.kind === 'setup')
  const hasRuntimes = blockers.some(b => b.kind === 'runtimes')
  const summary = blockers.map(b => b.label).join(' · ')
  return `
    <div class="mfg-inline-bar is-missing">
      <div class="mfg-inline-info">
        <span class="dot warn"></span>
        <span>
          <strong>Action required before playing</strong>
          <span class="mfg-inline-sub">${esc(summary)}</span>
        </span>
      </div>
      <div class="mfg-inline-actions">
        ${hasSetup ? `<button type="button" class="btn sm${!hasRuntimes ? ' primary' : ''}" data-action="notice-open-setup">PC Setup</button>` : ''}
        ${hasRuntimes ? `<button type="button" class="btn sm primary" data-action="notice-open-runtimes">Runtimes</button>` : ''}
      </div>
    </div>`
}

function updatePlayGuardBanner(): void {
  const host = el('play-guard-banner')
  if (host) host.innerHTML = renderPlayGuardBannerInner()
}

/** Contextual dimming rules inspired by Downhill Revived (`when` + `offHint`). */
function getFieldDimState(key: string): { disabled: boolean; offHint?: string } {
  const up = settingValue('upscaler')
  const fg = settingValue('frame_generation')
  const fgOff = fg === 'default' || fg === 'off'
  const gen = settingValue('frame_generator')

  if (
    key === 'hdr_peak_brightness' ||
    key === 'hdr_black_level' ||
    key === 'hdr_brightness' ||
    key === 'hdr_paper_white'
  ) {
    if (settingValue('hdr') !== 'on') {
      return { disabled: true, offHint: 'Only when HDR is enabled above.' }
    }
  }
  if (key === 'upscaler_mode' || key === 'upscaler_sharpening') {
    if (up === 'off') return { disabled: true, offHint: 'Only when Upscaler is enabled.' }
  }
  if (key === 'dlssPreset' || key === 'ray_reconstruction' || key === 'dlssInt8') {
    if (up === 'off' || up === 'fsr' || up === 'xess') {
      return { disabled: true, offHint: 'Only when Upscaler is set to DLSS or Auto.' }
    }
  }
  if (key === 'upscaler_sharpener') {
    if (up === 'off' || up === 'fsr' || up === 'xess') {
      return { disabled: true, offHint: 'Only when Upscaler is set to DLSS or Auto (FSR/XeSS handle sharpening).' }
    }
    const sharp = settingValue('upscaler_sharpening')
    if (sharp === 'off') {
      return { disabled: true, offHint: 'Turn on Upscaler Sharpening above to choose RCAS or CAS.' }
    }
  }
  if (key === 'frame_generator') {
    if (fgOff) return { disabled: true, offHint: 'Turn on Frame Generation above to choose DLSS, FSR, or XeSS.' }
  }
  if (key === 'useMfgUnlocker') {
    if (fgOff) return { disabled: true, offHint: 'Turn on Frame Generation above to use MFG-Unlocker.' }
    if (gen === 'fsr' || gen === 'xess') return { disabled: true, offHint: 'Only used with DLSS Frame Generation.' }
  }
  return { disabled: false }
}

/* ============================================================================
 * Notices & Instant Auto-Save Persistence
 * ============================================================================ */

function setNotice(text?: unknown, error = false, actions?: NoticeAction[]): void {
  notice = text === undefined || text === '' ? undefined : { text: String(text), error, actions }
  renderNotice()
}

function refineFailureNotice(raw: string): { text: string; actions: NoticeAction[] } {
  const isPagefileOom = /os error 1455|virtual memory \/ pagefile|paging file is too small/i.test(raw)
  const isGpuReset = /0x887a000[567]|gpu driver reset|device removed/i.test(raw)
  const isVramOrOom = !isPagefileOom && /0xc0000409|out of vram/i.test(raw)
  const missingFixes = setupChecks.filter(c => c.fix && c.id !== 'gpu' && c.id !== 'driver')
  const warnings = setupChecks.filter(c => (c.status === 'bad' || c.status === 'warn') && !c.fix)

  const actions: NoticeAction[] = []
  if (missingFixes.length > 0) {
    actions.push({ label: `Apply missing fixes (${missingFixes.length})`, action: 'setup-apply-all', primary: true })
    actions.push({ label: 'Open PC Setup', action: 'notice-open-setup' })
  }

  if (isPagefileOom) {
    const pf = setupChecks.find(c => c.id === 'pagefile')
    if (pf?.fix) {
      return {
        text: `Windows ran out of virtual memory / pagefile (os error 1455): ${pf.detail} Click below to set your pagefile to System Managed, then restart Windows.`,
        actions: [
          { label: 'Set Pagefile to System Managed', action: 'setup-apply-all', primary: true },
          { label: 'Open PC Setup', action: 'notice-open-setup' },
          { label: 'Open Logs Folder', action: 'open-logs' },
        ],
      }
    }
    const detail = pf?.status === 'warn' ? ` ${pf.detail}` : ' Free up 20+ GB on your Windows drive (or add a pagefile on another SSD) and close browsers/heavy apps.'
    return {
      text: `Windows ran out of virtual memory / pagefile (os error 1455): Commit limit was exhausted.${detail}`,
      actions: [
        { label: 'Open PC Setup', action: 'notice-open-setup' },
        { label: 'Open Logs Folder', action: 'open-logs' },
      ],
    }
  }

  if (isGpuReset || isVramOrOom) {
    const code = /0x887a0006/i.test(raw)
      ? '0x887A0006'
      : /0x887a0007/i.test(raw)
        ? '0x887A0007'
        : isVramOrOom
          ? '0xC0000409'
          : '0x887A0005'
    const prefix = isVramOrOom
      ? `Out of VRAM / memory (${code})`
      : `GPU Driver Reset / Device Removed (${code})`

    if (missingFixes.length > 0) {
      const names = missingFixes.map(c => c.title).join(', ')
      return {
        text: `${prefix}: ${missingFixes.length} PC Setup ${missingFixes.length === 1 ? 'fix is' : 'fixes are'} not applied yet (${names}). Apply them below and try again.`,
        actions: [...actions, { label: 'Open Logs Folder', action: 'open-logs' }],
      }
    }

    // All PC Setup fixes are already applied — only suggest settings not yet lowered.
    const tips: string[] = []
    const tex = String(settingValue('texture_detail') ?? 'default').toLowerCase()
    if (tex === 'default' || tex === 'full' || tex === '0') tips.push('lower Texture Detail (-1 or -2)')
    const fg = String(settingValue('frame_generation') ?? 'off').toLowerCase()
    if (fg !== 'off' && fg !== 'default' && fg !== '0') tips.push('try Frame Generation Off')
    const mode = String(settingValue('upscaler_mode') ?? '').toLowerCase()
    if (mode === 'native' || mode === 'ultra quality' || mode === 'quality') {
      tips.push('lower Upscaler Mode to Balanced or Performance')
    }
    if (config.launch.console === 'series-x') {
      tips.push('try Xbox Series S profile to cut VRAM usage')
    }
    if (warnings.length > 0) {
      tips.push(`check ${warnings.map(w => w.title).join(', ')} in PC Setup`)
    }
    tips.push('close browsers and overlays (Discord, GeForce Experience, RivaTuner)')

    const nextStep = tips.length > 0 ? `To reduce GPU memory pressure: ${tips.join('; ')}.` : ''
    return {
      text: `${prefix}: your PC Setup checks already pass. ${nextStep} If it keeps happening, share your logs from Open Logs Folder.`,
      actions: [
        { label: 'Open Graphics Settings', action: 'notice-open-graphics', primary: true },
        { label: 'Open Logs Folder', action: 'open-logs' },
      ],
    }
  }

  actions.push({ label: 'Open Logs Folder', action: 'open-logs' })
  return { text: raw, actions }
}

function renderNotice(): void {
  const host = el('notice')
  if (!host) return
  if (!notice) {
    host.hidden = true
    return
  }
  host.hidden = false
  host.classList.toggle('error', notice.error)
  const actionsHtml = notice.actions?.length
    ? `<div class="notice-actions">${notice.actions
        .map(a => `<button type="button" class="btn sm${a.primary ? ' primary' : ''}" data-action="${esc(a.action)}"><span>${esc(a.label)}</span></button>`)
        .join('')}</div>`
    : ''
  host.innerHTML = `<div class="notice-body"><span>${esc(notice.text)}</span>${actionsHtml}</div>
    <button type="button" class="notice-close" data-action="dismiss-notice" aria-label="Dismiss notice">${icons.close}</button>`
}

function flashSaved(label: string): void {
  saveFlashText = label
  window.clearTimeout(saveFlashTimer)
  updateSyncPill()
  saveFlashTimer = window.setTimeout(() => {
    saveFlashText = ''
    updateSyncPill()
  }, 2400)
}

function updateSyncPill(): void {
  const pill = el('settings-sync-pill')
  if (!pill) return
  if (savingCount > 0) {
    pill.classList.add('is-busy')
    pill.innerHTML = `<span class="dot live"></span><span>Saving…</span>`
  } else if (saveFlashText) {
    pill.classList.remove('is-busy')
    pill.innerHTML = `<span class="dot ok"></span><span>${esc(saveFlashText)}</span>`
  } else {
    pill.classList.remove('is-busy')
    pill.innerHTML = `<span class="dot ok"></span><span>Auto-saved</span>`
  }
  pill.classList.toggle('is-flash', savingCount === 0 && !!saveFlashText)
  pill.title = 'Changes save automatically'
}

function saveConfig(flashLabel?: string): Promise<void> {
  const snapshot = structuredClone(config)
  savingCount++
  updateSyncPill()
  const write = configQueue.then(() => invoke<void>('save_config', { config: snapshot }))
  configQueue = write
    .then(() => {
      if (flashLabel) flashSaved(`Saved · ${flashLabel}`)
    })
    .catch(error => setNotice(error, true))
    .finally(() => {
      savingCount = Math.max(0, savingCount - 1)
      updateSyncPill()
    })
  return write
}

function flushSettingWrites(flashLabel?: string): Promise<void> {
  window.clearTimeout(settingFlushTimer)
  settingFlushTimer = undefined
  const batch = { ...pendingSettingWrites }
  const keys = Object.keys(batch)
  if (!keys.length) return settingsQueue
  pendingSettingWrites = {}

  if (!config.paths.dataDir) {
    setNotice('Configure Data Directory in Settings → Game & Paths to save settings.ini.', true)
    return Promise.resolve()
  }

  savingCount++
  settingsRequest++
  updateSyncPill()
  const dataDir = config.paths.dataDir
  const write = settingsQueue.then(() => invoke<Values>('save_settings', { dataDir, changes: batch }))
  settingsQueue = write
    .then(result => {
      values = result
      if (flashLabel) flashSaved(`Saved · ${flashLabel}`)
    })
    .catch(error => {
      setNotice(error, true)
      void refreshSettings()
    })
    .finally(() => {
      savingCount = Math.max(0, savingCount - 1)
      updateSyncPill()
    })
  return settingsQueue
}

function saveTitleSetting(key: string, nextValue: string, label?: string, debounceMs = 0): void {
  if (nextValue === 'default') delete values[key]
  else values[key] = nextValue
  pendingSettingWrites[key] = nextValue

  // Clamp 3x/4x down to 2x when switching to a generator that caps this GPU at 2x.
  if (key === 'frame_generator' && (nextValue === 'fsr' || (nextValue === 'xess' && !isIntelGpu()))) {
    const fg = settingValue('frame_generation')
    if (fg === '3x' || fg === '4x') {
      values.frame_generation = '2x'
      pendingSettingWrites.frame_generation = '2x'
    }
  }

  const readable = label ?? definitions.get(key)?.label ?? key
  const valLabel = nextValue === 'default' ? 'Auto' : formatChoiceLabel(nextValue)
  const flashMsg = `${readable}: ${valLabel}`

  if (debounceMs > 0) {
    window.clearTimeout(settingFlushTimer)
    settingFlushTimer = window.setTimeout(() => {
      void flushSettingWrites(flashMsg)
    }, debounceMs)
  } else {
    void flushSettingWrites(flashMsg)
  }
}

function scheduleColorSave(): void {
  window.clearTimeout(colorSaveTimer)
  colorSaveTimer = window.setTimeout(() => {
    void saveConfig().catch(() => undefined)
  }, 220)
}

/* ============================================================================
 * Live Process Log Parsing (FPS & Shader Prep Counters)
 * ============================================================================ */

function resetLiveMetrics(kind: ProcessKind): void {
  telemetry = { startedAt: Date.now(), fps: null, frameMs: null }
  if (kind === 'shaders') {
    shaderStats = { translated: null, total: null, cached: null, pipelines: null }
    shaderPipelineSum = 0
  }
}

function ingestLogMetrics(line: LogLine): void {
  const text = line.text
  if (process?.active && process.kind === 'play') {
    const fpsMatch = text.match(/\b(\d+(?:\.\d+)?)\s*fps(?:,\s*(\d+(?:\.\d+)?)\s*ms\/frame)?/i)
    if (fpsMatch) {
      const fps = Number.parseFloat(fpsMatch[1])
      if (Number.isFinite(fps)) telemetry.fps = fps
      if (fpsMatch[2]) {
        const ms = Number.parseFloat(fpsMatch[2])
        if (Number.isFinite(ms)) telemetry.frameMs = ms
      }
      updateHeroLiveReadout()
      updateTopbarLiveChip()
    }
  }

  if (process?.active && process.kind === 'shaders') {
    let changed = false
    const prog = text.match(/PROGRESS\s+(\d+)\/(\d+)/i)
    if (prog) {
      shaderStats.translated = Number.parseInt(prog[1], 10)
      shaderStats.total = Number.parseInt(prog[2], 10)
      changed = true
    }
    const progs = text.match(/programs\s+(\d+)\s+translated\s+of\s+(\d+)/i)
    if (progs) {
      shaderStats.translated = Number.parseInt(progs[1], 10)
      shaderStats.total = Number.parseInt(progs[2], 10)
      changed = true
    }
    const cachedKv = text.match(/(?:cached|cache\s*hits?)[=:\s]+(\d+)/i)
    if (cachedKv) {
      shaderStats.cached = Number.parseInt(cachedKv[1], 10)
      changed = true
    } else {
      const dups = text.match(/containers\s+\d+\s+\((\d+)\s+duplicates?\s+skipped\)/i)
      if (dups) {
        shaderStats.cached = Number.parseInt(dups[1], 10)
        changed = true
      }
    }
    const pipeKv = text.match(/pipelines[=:\s]+(\d+)/i)
    if (pipeKv) {
      shaderStats.pipelines = Number.parseInt(pipeKv[1], 10)
      changed = true
    } else {
      const dxilPipe = text.match(/(\d+)\s+pipelines\b/i)
      if (dxilPipe) {
        shaderPipelineSum += Number.parseInt(dxilPipe[1], 10)
        shaderStats.pipelines = shaderPipelineSum
        changed = true
      }
    }
    if (changed) updateShaderDrawer()
  }
}

/* ============================================================================
 * Chrome, Navigation & Live Indicator Updates
 * ============================================================================ */

function getPageTitleHtml(): string {
  if (tab === 'Setup') return esc(t('PC Setup'))
  if (tab !== 'Play') return esc(t(tab))
  if (process?.active && process.kind === 'play') return 'Playing <b>GTA VI</b>'
  if (process?.active && process.kind === 'shaders') return esc(t('Prepare Shaders'))
  if (!ready) return 'Set up <b>cekcokGG</b>'
  return esc(t('Ready to play'))
}

function getTopbarSubtitle(): string {
  switch (tab) {
    case 'Play':
      return ready
        ? `cekcokGG v${boot?.appVersion ?? ''} · Quick settings save automatically and apply when the game starts.`
        : 'Two steps: point cekcokGG at the game and at cekcokgg.exe. Everything else is set up for you.'
    case 'Setup':
      return 'Checks your PC for the usual causes of crashes and low FPS, and fixes them in one click.'
    case 'Settings':
      return 'Synced with settings.ini and the launcher config. Changes save automatically and apply the next time the game starts.'
    case 'Mods': {
      const count = modList?.mods.length ?? 0
      return modList ? `${count} native mod${count === 1 ? '' : 's'} detected` : 'Native .dll / .asi & VISE mods'
    }
    case 'Runtimes': {
      const verified = packages.filter(p => p.status === 'Verified').length
      return runtimesChecked
        ? `${verified} / ${packages.length} verified · SHA-256`
        : 'Signed runtimes & MFG-Unlocker'
    }
  }
}

function updateTopbarLiveChip(): void {
  const promo = el('id-lang-promo')
  if (promo) promo.hidden = !!process?.active
  const chip = el('topbar-live-chip')
  if (!chip) return
  if (process?.active) {
    chip.hidden = false
    const label = el('topbar-live-label')
    if (label) {
      if (process.kind === 'play') {
        const elapsed = telemetry.startedAt ? formatDuration(Date.now() - telemetry.startedAt) : '00:00'
        const fpsPart = telemetry.fps != null ? ` · ${telemetry.fps.toFixed(0)} FPS` : ''
        label.textContent = `Running ${elapsed}${fpsPart}`
      } else if (process.kind === 'shaders') {
        const pct =
          process.done != null && process.total != null && process.total > 0
            ? ` ${Math.round((Math.min(process.done, process.total) / process.total) * 100)}%`
            : ''
        label.textContent = `Shaders${pct}`
      } else {
        label.textContent = 'NV Profile…'
      }
    }
  } else if (runtimeBusy) {
    chip.hidden = false
    const label = el('topbar-live-label')
    if (label) label.textContent = runtimeProgress?.message ? `Installing · ${runtimeProgress.message}` : 'Installing runtimes…'
  } else {
    chip.hidden = true
  }
}

function updatePaletteTrigger(): void {
  const active = detectActivePreset(config.theme)
  const custom = hasCustomTokenOverrides(config.theme)
  const preset = getPreset(active)
  const resolved = resolveEffectiveTokens(config.theme)
  const nameEl = el('palette-trigger-name')
  const swatchesEl = el('palette-trigger-swatches')
  if (nameEl) nameEl.textContent = custom ? `${preset.name} (Custom)` : preset.name
  if (swatchesEl) {
    swatchesEl.innerHTML = [resolved.bg, resolved.surface, resolved.accent]
      .map(c => `<span class="swatch-dot" style="background:${c}"></span>`)
      .join('')
  }
  for (const btn of document.querySelectorAll<HTMLButtonElement>('.theme-chip[data-preset]')) {
    btn.setAttribute('aria-pressed', String(btn.dataset.preset === active && !custom))
  }
}

function updateChrome(): void {
  for (const btn of document.querySelectorAll<HTMLButtonElement>('[data-tab]')) {
    const selected = btn.dataset.tab === tab
    btn.setAttribute('aria-selected', String(selected))
    btn.tabIndex = selected ? 0 : -1
  }

  const runtimesBadge = el('nav-badge-runtimes')
  if (runtimesBadge) {
    const missing = packages.filter(p => p.status !== 'Verified').length
    if (!runtimesChecked || packages.length === 0 || missing === 0) {
      runtimesBadge.hidden = true
    } else {
      runtimesBadge.hidden = false
      runtimesBadge.textContent = String(missing)
    }
  }

  const launchBlockers = getLaunchBlockers()
  const canPlay = launchBlockers.length === 0

  const statusDot = el('rail-status-dot')
  const statusText = el('rail-status-text')
  if (statusDot && statusText) {
    statusDot.className = 'dot'
    if (stopping) {
      statusDot.classList.add('warn')
      statusText.textContent = 'Stopping…'
    } else if (process?.active) {
      statusDot.classList.add('live')
      if (process.kind === 'play') {
        const elapsed = telemetry.startedAt ? formatDuration(Date.now() - telemetry.startedAt) : '00:00'
        statusText.textContent = `Running · ${elapsed}`
      } else if (process.kind === 'shaders') {
        const pct =
          process.done != null && process.total != null && process.total > 0
            ? ` · ${Math.round((Math.min(process.done, process.total) / process.total) * 100)}%`
            : ''
        statusText.textContent = `Shaders${pct}`
      } else {
        statusText.textContent = 'NV Profile…'
      }
    } else if (starting) {
      statusDot.classList.add('live')
      statusText.textContent = 'Starting…'
    } else if (updateInstalling) {
      statusDot.classList.add('live')
      statusText.textContent = 'Updating…'
    } else if (runtimeBusy) {
      statusDot.classList.add('live')
      statusText.textContent = 'Installing…'
    } else if (process?.failed) {
      statusDot.classList.add('danger')
      statusText.textContent = 'Last run failed'
    } else if (canPlay) {
      statusDot.classList.add('ok')
      statusText.textContent = 'Ready to play'
    } else {
      statusDot.classList.add('warn')
      statusText.textContent = 'Setup required'
    }
  }

  const titleEl = el('topbar-title')
  const metaEl = el('topbar-meta')
  if (titleEl) titleEl.innerHTML = getPageTitleHtml()
  if (metaEl) metaEl.textContent = getTopbarSubtitle()
  updateTopbarLiveChip()
  updatePaletteTrigger()

  const quickLaunch = el<HTMLButtonElement>('topbar-launch')
  if (quickLaunch) {
    const isRunning = !!process?.active
    const label = isRunning
      ? stopping
        ? process?.kind === 'play' ? t('Stopping…') : t('Canceling…')
        : process?.kind === 'play' ? t('Stop') : t('Cancel')
      : starting
        ? t('Starting…')
        : t('Play')
    quickLaunch.innerHTML = `${isRunning ? icons.stop : icons.play}<span>${esc(label)}</span>`
    quickLaunch.classList.toggle('is-running', isRunning)
    quickLaunch.disabled = stopping || starting || runtimeBusy || updateInstalling || (!isRunning && !canPlay)
    quickLaunch.title = !isRunning && !canPlay ? launchBlockers.map(b => b.label).join('\n') : ''
  }

  updateHeroLiveReadout()
  updateShaderDrawer()
  updateHomeConsoleVisibility()
  updatePlayGuardBanner()
  updateSyncPill()
  drawUpdateUi()

  const gameBusy = isBusyProcess()
  const heroIntro = el('home-hero-intro')
  if (heroIntro) heroIntro.hidden = gameBusy
  for (const btn of document.querySelectorAll<HTMLButtonElement>('[data-process]')) {
    const playBlocked = btn.dataset.process === 'play' && !canPlay
    btn.disabled = gameBusy || runtimeBusy || updateInstalling || !config.paths.larpExe || playBlocked
    btn.title = playBlocked ? launchBlockers.map(b => b.label).join('\n') : ''
  }
  for (const btn of document.querySelectorAll<HTMLButtonElement>('[data-runtime]')) {
    btn.disabled = gameBusy || runtimeBusy || updateInstalling || btn.dataset.unavailable === 'true'
  }
  for (const btn of document.querySelectorAll<HTMLButtonElement>('[data-action="install-dlss-fg"]')) {
    btn.disabled = gameBusy || runtimeBusy || updateInstalling || !config.paths.larpExe
  }
  for (const ctrl of document.querySelectorAll<HTMLSelectElement | HTMLInputElement>(
    'select[data-setting], select[data-option], input[data-slider]',
  )) {
    if (ctrl.dataset.intrinsicDisabled === undefined) {
      ctrl.dataset.intrinsicDisabled = ctrl.disabled ? 'true' : 'false'
    }
    ctrl.disabled = gameBusy || ctrl.dataset.intrinsicDisabled === 'true'
  }
  for (const btn of document.querySelectorAll<HTMLButtonElement>(
    '[data-seg-kind], [data-action="apply-best-preset"], [data-action="reset-tab"], [data-action="reload-settings"], [data-action="setup-fix"], [data-action="setup-apply-all"], [data-action="setup-recheck"], [data-action="saves-import"], [data-action="saves-browse"], [data-action="check-update"], [data-action="install-update"], [data-pick], [data-clear-path], [data-action="trim-fit"], [data-action="undo-fit"]',
  )) {
    if (btn.dataset.intrinsicDisabled === undefined) {
      btn.dataset.intrinsicDisabled = btn.disabled ? 'true' : 'false'
    }
    btn.disabled = gameBusy || editingProfile || btn.dataset.intrinsicDisabled === 'true'
  }
  const profBlocked = profileEditBlocked()
  for (const select of document.querySelectorAll<HTMLSelectElement>('[data-profile-select]')) {
    select.disabled = profBlocked
  }
  for (const btn of document.querySelectorAll<HTMLButtonElement>('#profile-controls button')) {
    if (btn.dataset.intrinsicDisabled === undefined) {
      btn.dataset.intrinsicDisabled = btn.disabled ? 'true' : 'false'
    }
    btn.disabled = profBlocked || btn.dataset.intrinsicDisabled === 'true'
  }
}

/* ============================================================================
 * Shared Control Renderers (Clean Flat Hairline Rows)
 * ============================================================================ */

function renderSegmentedHtml(
  kind: 'setting' | 'option',
  key: string,
  current: string,
  options: SegmentedOption[],
  disabled = false,
): string {
  return `<div class="segmented" role="radiogroup" aria-label="${esc(key)}">${options
    .map(opt => {
      const pressed = opt.matches ? opt.matches.includes(current) : current === opt.value
      const isDisabled = disabled || Boolean(opt.disabled)
      const titleAttr = opt.title ? ` title="${esc(opt.title)}"` : ''
      return `<button type="button" class="seg-btn" data-seg-kind="${kind}" data-seg-key="${esc(key)}" data-seg-value="${esc(opt.value)}" aria-pressed="${pressed}"${titleAttr}${isDisabled ? ' disabled' : ''}>${esc(t(opt.label))}</button>`
    })
    .join('')}</div>`
}

function defaultResolutionLabel(): string {
  return isSeriesS()
    ? t('Default ({0} · {1})', '1920×1080', 'Series S')
    : t('Default ({0} · {1})', '3840×2160', 'Series X')
}

function renderResolutionSelectHtml(id: string): string {
  const resDef = definitions.get('resolution')
  const choices = resDef?.choices ?? ['1280x720', '1600x900', '1920x1080', '2560x1440', '3840x2160']
  const current = config.launch.resolution || 'default'
  const opts: [string, string][] = [
    ['default', defaultResolutionLabel()],
    ...choices.map(c => [c, formatChoiceLabel(c)] as [string, string]),
  ]
  return `
    <div class="select-wrap">
      <select id="${id}" class="select-native" data-option="resolution">
        ${opts.map(([v, l]) => `<option value="${esc(v)}"${current === v ? ' selected' : ''}>${esc(l)}</option>`).join('')}
      </select>
      <span class="select-chevron">${icons.chevron}</span>
    </div>`
}

/** The game asserts at a native render size on Series S guest 0x60, so Native / DLAA is Series X only. */
function isSeriesS(): boolean {
  return config.launch.console !== 'series-x'
}

/** A setting's choices as this console can take them. */
function choicesFor(key: string, choices: string[]): string[] {
  return key === 'upscaler_mode' && isSeriesS() ? choices.filter(c => c !== 'native') : choices
}

/** On Low / Xbox S a saved Native / DLAA becomes Quality. */
function dropNativeOnSeriesS(): void {
  if (isSeriesS() && settingValue('upscaler_mode') === 'native') {
    saveTitleSetting('upscaler_mode', 'quality', 'Upscaler Mode (Native is Xbox X only)')
  }
}

function renderConsoleSelectHtml(id: string): string {
  const field = launchFields.find(f => f.key === 'console')
  const choices = field?.choices ?? []
  return `
    <div class="select-wrap wide">
      <select id="${id}" class="select-native" data-option="console">
        ${choices.map(([v, l]) => `<option value="${esc(v)}"${config.launch.console === v ? ' selected' : ''}>${esc(t(l))}</option>`).join('')}
      </select>
      <span class="select-chevron">${icons.chevron}</span>
    </div>`
}

function renderConsolePresetSelectHtml(id: string): string {
  const field = launchFields.find(f => f.key === 'consolePreset')
  const choices = field?.choices ?? []
  const current = config.launch.consolePreset || 'auto'
  return `
    <div class="select-wrap wide">
      <select id="${id}" class="select-native" data-option="consolePreset">
        ${choices.map(([v, l]) => `<option value="${esc(v)}"${current === v ? ' selected' : ''}>${esc(t(l))}</option>`).join('')}
      </select>
      <span class="select-chevron">${icons.chevron}</span>
    </div>`
}

function renderGameLanguageSelectHtml(id: string): string {
  const field = launchFields.find(f => f.key === 'gameLanguage')
  const choices = field?.choices ?? []
  const current = config.launch.gameLanguage || 'auto'
  return `
    <div class="select-wrap wide">
      <select id="${id}" class="select-native" data-option="gameLanguage">
        ${choices.map(([v, l]) => `<option value="${esc(v)}"${current === v ? ' selected' : ''}>${esc(t(l))}</option>`).join('')}
      </select>
      <span class="select-chevron">${icons.chevron}</span>
    </div>`
}

function renderUpscalerModeSelectHtml(id: string, disabled = false): string {
  const def = definitions.get('upscaler_mode')
  const choices = choicesFor('upscaler_mode', def?.choices ?? ['native', 'ultra quality', 'quality', 'balanced', 'performance', 'ultra performance'])
  const current = settingValue('upscaler_mode')
  const autoModeLabel = t('Auto ({0})', t(formatChoiceLabel(defaultUpscalerMode(config.launch.console))))
  const opts: [string, string][] = [
    ['default', autoModeLabel],
    ...choices.map(c => [c, formatChoiceLabel(c)] as [string, string]),
  ]
  return `
    <div class="select-wrap">
      <select id="${id}" class="select-native" data-setting="upscaler_mode"${disabled ? ' disabled' : ''}>
        ${opts.map(([v, l]) => `<option value="${esc(v)}"${current === v ? ' selected' : ''}>${esc(l)}</option>`).join('')}
      </select>
      <span class="select-chevron">${icons.chevron}</span>
    </div>`
}

/* ============================================================================
 * PLAY VIEW (First-Run 2-Step Setup OR Ready Quick-Launch + Quick Graphics)
 * ============================================================================ */

function updateHeroLiveReadout(): void {
  const box = el('hero-telemetry')
  if (!box) return
  const show = !!process?.active && process.kind === 'play'
  box.hidden = !show
  if (!show) return

  const elapsedEl = el('telemetry-elapsed')
  const fpsEl = el('telemetry-fps')
  const msEl = el('telemetry-ms')
  if (elapsedEl) {
    elapsedEl.textContent = telemetry.startedAt ? formatDuration(Date.now() - telemetry.startedAt) : '00:00'
  }
  if (fpsEl) {
    fpsEl.innerHTML = telemetry.fps != null ? `${telemetry.fps.toFixed(1)}<small>fps</small>` : '—'
  }
  if (msEl) {
    msEl.innerHTML = telemetry.frameMs != null ? `${telemetry.frameMs.toFixed(1)}<small>ms</small>` : '—'
  }
}

function updateShaderDrawer(): void {
  const drawer = el('shader-drawer')
  if (!drawer) return
  const show = !!process?.active && process.kind === 'shaders'
  drawer.hidden = !show
  if (!show || !process) return

  const msgEl = el('shader-msg')
  const pctEl = el('shader-pct')
  const track = el('shader-track')
  const fill = el('shader-fill')
  const cTrans = el('shader-c-translated')
  const cCached = el('shader-c-cached')
  const cPipes = el('shader-c-pipelines')
  const cElapsed = el('shader-c-elapsed')
  const cancelBtn = el<HTMLButtonElement>('shader-cancel')

  const done = process.done ?? shaderStats.translated
  const total = process.total ?? shaderStats.total
  const hasDeterminate = done != null && total != null && total > 0
  const pct = hasDeterminate ? Math.min(100, Math.round((Math.min(done, total) / total) * 100)) : null

  if (msgEl) {
    if (hasDeterminate) {
      msgEl.textContent = `Translating shaders · ${done.toLocaleString()} / ${total.toLocaleString()}`
    } else if (!process.message || /^preparing shaders$/i.test(process.message.trim()) || /^starting/i.test(process.message.trim())) {
      msgEl.textContent = 'Scanning game shader archives (~1–2 min on first pass)…'
    } else {
      msgEl.textContent = process.message
    }
  }
  if (cancelBtn) cancelBtn.disabled = stopping

  if (pctEl) pctEl.textContent = pct != null ? `${pct}%` : '…'
  if (track && fill) {
    track.classList.toggle('indeterminate', !hasDeterminate)
    fill.style.width = pct != null ? `${pct}%` : '34%'
  }

  if (cTrans) {
    cTrans.textContent =
      done != null && total != null ? `${done.toLocaleString()} / ${total.toLocaleString()}` : done != null ? done.toLocaleString() : '—'
  }
  if (cCached) cCached.textContent = shaderStats.cached != null ? shaderStats.cached.toLocaleString() : '—'
  if (cPipes) cPipes.textContent = shaderStats.pipelines != null ? shaderStats.pipelines.toLocaleString() : '—'
  if (cElapsed) {
    cElapsed.textContent = telemetry.startedAt ? formatDuration(Date.now() - telemetry.startedAt) : '00:00'
  }
}

function renderFirstRunSetup(): string {
  const step1Done = pathStates.gameDir.state === 'ok'
  const step2Done = pathStates.larpExe.state === 'ok'
  const extraIssue =
    pathStates.dataDir.state !== 'ok'
      ? `Data directory: ${pathStates.dataDir.detail}`
      : pathStates.cacheDir.state !== 'ok'
        ? `Cache directory: ${pathStates.cacheDir.detail}`
        : ''

  return `
    <section class="onboarding-card" aria-label="First-time setup">
      <ol class="setup-steps">
        <li class="setup-step ${step1Done ? 'done' : 'now'}">
          <span class="step-num">${step1Done ? icons.check : '1'}</span>
          <div class="step-copy">
            <strong>Choose your game folder</strong>
            <small class="${pathStates.gameDir.state === 'error' ? 'bad' : ''}">${esc(
              step1Done ? config.paths.gameDir : pathStates.gameDir.state === 'error' ? pathStates.gameDir.detail : 'Folder containing game_scarlett_master.exe',
            )}</small>
          </div>
          <button type="button" class="btn ${step1Done ? 'sm' : 'primary sm'}" data-pick="gameDir">
            ${icons.folder}<span>${step1Done ? 'Change' : 'Choose Folder'}</span>
          </button>
        </li>
        <li class="setup-step ${step2Done ? 'done' : step1Done ? 'now' : ''}">
          <span class="step-num">${step2Done ? icons.check : '2'}</span>
          <div class="step-copy">
            <strong>Locate cekcokgg.exe</strong>
            <small class="${pathStates.larpExe.state === 'error' ? 'bad' : ''}">${esc(
              step2Done ? config.paths.larpExe : pathStates.larpExe.state === 'error' ? pathStates.larpExe.detail : 'Found automatically when placed beside the launcher',
            )}</small>
          </div>
          <button type="button" class="btn ${step2Done ? 'sm' : step1Done ? 'primary sm' : 'sm'}" data-pick="larpExe">
            ${icons.folder}<span>${step2Done ? 'Change' : 'Browse'}</span>
          </button>
        </li>
        <li class="setup-step done">
          <span class="step-num">${icons.check}</span>
          <div class="step-copy">
            <strong>Game language</strong>
            <small>Subtitles &amp; UI text language (includes Bahasa Indonesia Mod)</small>
          </div>
          ${renderGameLanguageSelectHtml('setup-game-language')}
        </li>
      </ol>
      ${
        extraIssue
          ? `<div class="setup-extra-issue">
              <span class="dot warn"></span>
              <span>${esc(extraIssue)}</span>
              <button type="button" class="link-btn" data-jump-settings="game">Fix in Game &amp; Paths</button>
            </div>`
          : ''
      }
    </section>`
}

function renderMfgBannerOnPlay(): string {
  if (!isNvidiaGpu()) return ''
  const stack = dlssFgStackState()
  const fgVal = settingValue('frame_generation')
  const fgActive = fgVal !== 'default' && fgVal !== 'off'
  const genVal = settingValue('frame_generator')
  const usingDlssFg = fgActive && genVal !== 'fsr' && genVal !== 'xess'

  if (!stack.checked) return ''

  if (stack.streamlineReady && stack.mfgReady) {
    const enabled = config.launch.useMfgUnlocker
    return `
      <div class="mfg-inline-bar">
        <div class="mfg-inline-info">
          <span class="dot ${enabled ? 'ok' : 'hollow'}"></span>
          <span>
            <strong>MFG-Unlocker v1.7.3</strong>
            <span class="mfg-inline-sub">${
              enabled
                ? usingDlssFg
                  ? 'Active · DLSS Frame Gen unlocked for RTX 20/30/40'
                  : 'Ready · unlocks DLSS Frame Gen (2×–4×) on RTX 20/30/40'
                : 'Installed but turned off'
            }</span>
          </span>
        </div>
        <div class="mfg-inline-actions">
          ${
            !usingDlssFg
              ? `<button type="button" class="btn sm" data-action="apply-best-preset">Enable DLSS FG 2×</button>`
              : ''
          }
          <label class="switch" title="Toggle built-in MFG-Unlocker">
            <input type="checkbox" data-option="useMfgUnlocker"${enabled ? ' checked' : ''}>
            <span class="switch-track"></span>
          </label>
        </div>
      </div>`
  }

  return `
    <div class="mfg-inline-bar is-missing">
      <div class="mfg-inline-info">
        <span class="dot warn"></span>
        <span>
          <strong>Unlock Native DLSS Frame Generation</strong>
          <span class="mfg-inline-sub">Install Streamline + built-in MFG-Unlocker (RTX 20/30/40) — much cleaner than FSR FG.</span>
        </span>
      </div>
      <div class="mfg-inline-actions">
        <button type="button" class="btn sm primary" data-action="install-dlss-fg">
          ${icons.download}<span>Install &amp; Unlock</span>
        </button>
      </div>
    </div>`
}

function renderXessBannerOnPlay(): string {
  if (!runtimesChecked) return ''
  const up = settingValue('upscaler')
  const fg = settingValue('frame_generation')
  const fgActive = fg !== 'default' && fg !== 'off'
  const gen = settingValue('frame_generator')
  const wantsXess = up === 'xess' || (fgActive && gen === 'xess')
  if (!wantsXess) return ''
  const missing = packages.some(pkg => pkg.id === 'xess' && pkg.status === 'Missing')
  if (!missing) return ''
  const unavailable = !config.paths.larpExe
  const disabled = unavailable || runtimeBusy || isBusyProcess() || updateInstalling
  return `
    <div class="mfg-inline-bar is-missing">
      <div class="mfg-inline-info">
        <span class="dot warn"></span>
        <span>
          <strong>Intel XeSS 3.0.2 Runtime Required</strong>
          <span class="mfg-inline-sub">Download verified Intel XeSS SR + Frame Gen + XeLL DLLs in one click.</span>
        </span>
      </div>
      <div class="mfg-inline-actions">
        <button type="button" class="btn sm primary" data-runtime="xess" data-unavailable="${unavailable}"${disabled ? ' disabled' : ''}>
          ${icons.download}<span>Install XeSS</span>
        </button>
      </div>
    </div>`
}

function renderQuickGraphicsInner(): string {
  return `
    <div class="quick-chip">
      <span class="quick-chip-label">${esc(t('Settings profile'))}</span>
      ${renderProfileSelect('play-profile')}
    </div>
    <div class="quick-chip">
      <span class="quick-chip-label">Console</span>
      ${renderConsoleSelectHtml('quick-console')}
    </div>
    <div class="quick-chip">
      <span class="quick-chip-label">${esc(t('Preset'))}</span>
      ${renderConsolePresetSelectHtml('quick-console-preset')}
    </div>
    <div class="quick-chip">
      <span class="quick-chip-label">Resolution</span>
      ${renderResolutionSelectHtml('quick-resolution')}
    </div>
    <div class="quick-chip">
      <span class="quick-chip-label">Language</span>
      ${renderGameLanguageSelectHtml('quick-game-language')}
    </div>`
}

function updateQuickGraphics(): void {
  const host = el('quick-graphics-body')
  if (host) host.innerHTML = renderQuickGraphicsInner()
  const vramHost = el('play-vram-hint')
  if (vramHost) vramHost.innerHTML = renderVramFitHintHtml()
  updateChrome()
}

function renderFactsBarInner(): string {
  const gpuShort = compactGpuName(hardware?.gpu, Boolean(hardware))
  const vram = hardware?.vramBytes != null ? formatBytes(hardware.vramBytes) : ''
  const gpuLine = vram ? `${gpuShort} · ${vram}` : gpuShort
  const gameName = config.paths.gameDir ? baseName(config.paths.gameDir) : 'Not set'
  const verifiedCount = packages.filter(p => p.status === 'Verified').length
  const totalCount = packages.length || TOTAL_RUNTIME_PACKAGES
  const rtOk = runtimesChecked && verifiedCount === totalCount
  const rtLabel = !runtimesChecked
    ? 'Checking runtimes…'
    : rtOk
      ? `${verifiedCount}/${totalCount} runtimes verified`
      : `${totalCount - verifiedCount} runtime${totalCount - verifiedCount === 1 ? '' : 's'} missing`

  return `
    <span class="fact-item" title="${esc(hardware?.gpu ?? '')}">
      <span class="dot ok"></span>
      <span>${esc(gpuLine)}</span>
    </span>
    <button type="button" class="fact-item clickable" data-jump-settings="game" title="${esc(config.paths.gameDir)}">
      ${icons.folder}
      <span>${esc(gameName)}</span>
    </button>
    <button type="button" class="fact-item clickable" data-tab="Runtimes">
      <span class="dot ${!runtimesChecked ? 'hollow' : rtOk ? 'ok' : 'warn'}"></span>
      <span>${esc(rtLabel)}</span>
    </button>`
}

function renderTelemetryCardInner(): string {
  const gpuName = hardware?.gpu ? compactGpuName(hardware.gpu, true) : 'Detecting GPU…'
  const archLabel = formatArchLabel(hardware?.arch)
  const vramGb = hardware?.vramBytes ? hardware.vramBytes / 1024 ** 3 : 0
  const vramText = vramGb > 0 ? `${Math.round(vramGb)} GB VRAM` : ''
  const ramText = hardware?.ramBytes ? `${Math.round(hardware.ramBytes / 1024 ** 3)} GB RAM` : ''
  const coresText = hardware?.logicalCores ? `${hardware.logicalCores}T CPU` : ''
  const hwSub = [vramText, ramText, coresText].filter(Boolean).join(' · ')
  return `
    <div class="telemetry-card-gpu">${esc(gpuName)}${archLabel ? `<span class="arch-badge">${esc(archLabel)}</span>` : ''}</div>
    ${hwSub ? `<div class="telemetry-card-meta">${esc(hwSub)}</div>` : ''}`
}

function updateFactsBar(): void {
  const bar = el('play-facts')
  if (bar) bar.innerHTML = renderFactsBarInner()
  const card = el('play-telemetry-card')
  if (card) card.innerHTML = renderTelemetryCardInner()
}

function renderPlay(): string {
  if (!ready) {
    return `
      <div class="play-stack">
        ${renderFirstRunSetup()}
        <footer class="facts-bar" id="play-facts">${renderFactsBarInner()}</footer>
      </div>`
  }

  const ver = boot?.appVersion || pkg.version

  return `
    <div class="launcher-home">
      <div class="launcher-home-top">
        <div class="launcher-promo-pill" id="id-lang-promo"${process?.active ? ' hidden' : ''}>
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.73 21a2 2 0 0 1-3.46 0"/></svg>
          <span>New: <strong>Bahasa Indonesia</strong> — full in-game subtitles &amp; UI! Select <strong>Indonesian</strong> in the <strong>Language</strong> dropdown below.</span>
        </div>
        <section class="live-panel" id="hero-telemetry" aria-label="Live game stats" hidden>
          <div class="live-stat">
            <span class="live-stat-label">Frame rate</span>
            <span class="live-stat-val" id="telemetry-fps">—</span>
          </div>
          <div class="live-stat">
            <span class="live-stat-label">Frame time</span>
            <span class="live-stat-val" id="telemetry-ms">—</span>
          </div>
          <div class="live-stat">
            <span class="live-stat-label">Session</span>
            <span class="live-stat-val" id="telemetry-elapsed">00:00</span>
          </div>
        </section>
        <div class="shader-drawer" id="shader-drawer" aria-label="Shader preparation" hidden>
          <div class="shader-drawer-top">
            <div class="shader-drawer-title">
              <span class="dot live"></span>
              <span>Preparing Shaders</span>
              <span class="shader-drawer-msg" id="shader-msg">Starting…</span>
            </div>
            <div class="shader-drawer-right">
              <span class="shader-pct" id="shader-pct">…</span>
              <button type="button" class="btn sm" id="shader-cancel" data-action="stop-process">Cancel</button>
            </div>
          </div>
          <div class="progress-track indeterminate" id="shader-track" role="progressbar" aria-label="Shader preparation progress">
            <div class="progress-fill" id="shader-fill"></div>
          </div>
          <dl class="shader-counters">
            <div class="shader-counter"><dt>Translated</dt><dd id="shader-c-translated">—</dd></div>
            <div class="shader-counter"><dt>Cached</dt><dd id="shader-c-cached">—</dd></div>
            <div class="shader-counter"><dt>Pipelines</dt><dd id="shader-c-pipelines">—</dd></div>
            <div class="shader-counter"><dt>Elapsed</dt><dd id="shader-c-elapsed">00:00</dd></div>
          </dl>
        </div>
        <section class="home-console-drawer" id="home-console-drawer" aria-label="Live console" hidden>
          ${renderConsole(logLines, logFilter, autoScroll)}
        </section>
      </div>

      <div class="launcher-home-bottom">
        <div class="launcher-hero">
          <div class="launcher-hero-intro" id="home-hero-intro"${isBusyProcess() ? ' hidden' : ''}>
            <div class="launcher-kicker">
              <span class="launcher-ver-tag">v${esc(ver)}</span>
              <span>XBOX SERIES COMPATIBILITY LAYER</span>
            </div>
            <h1 class="launcher-title">cekcok<em>GG</em></h1>
            <p class="launcher-sub">DirectX 12 translation layer</p>

            <div class="launcher-quick-strip" id="quick-graphics-body">
              ${renderQuickGraphicsInner()}
            </div>
            <div id="play-vram-hint">${renderVramFitHintHtml()}</div>
          </div>

          <div id="play-guard-banner">${renderPlayGuardBannerInner()}</div>

          <div class="launcher-cta-row">
            <button type="button" class="launcher-play-cta" data-process="play">
              ${icons.play}
              <span>PLAY</span>
            </button>
            <button type="button" class="launcher-sec-cta" data-process="shaders">
              ${icons.shaders}
              <span>Prepare Shaders</span>
            </button>
            <button type="button" class="launcher-icon-cta" data-jump-settings="graphics" title="All Graphics Settings">
              ${icons.settings}
            </button>
          </div>
        </div>

        <div class="telemetry-card" id="play-telemetry-card" title="Detected Hardware">
          ${renderTelemetryCardInner()}
        </div>
      </div>
    </div>`
}

/* ============================================================================
 * SETTINGS VIEW (Downhill Revived Style: Clean Tabs, Flat Rows, Auto-Save)
 * ============================================================================ */

function renderImpactTags(key: string): string {
  const tags = settingImpactTags[key]
  if (!tags?.length) return ''
  return tags.map(tag => `<span class="impact-tag is-${tag.tone}">${esc(tag.label)}</span>`).join('')
}

function renderTitleSettingRow(def: Definition): string {
  const isRes = def.key === 'resolution'
  const isLaunch = def.launchOnly && def.key in config.launch
  const current = isLaunch ? String((config.launch as unknown as Record<string, unknown>)[def.key] ?? 'default') : settingValue(def.key)
  const modified = isLaunch ? isLaunchModified(def.key as keyof LaunchOptions) : isTitleModified(def.key)
  const dim = getFieldDimState(def.key)
  const id = (isLaunch ? 'option-' : 'setting-') + def.key
  const desc = dim.disabled && dim.offHint ? dim.offHint : friendlyDescriptions[def.key] ?? def.description

  let controlHtml = ''
  let cellClass = 'setting-control-cell'

  if (!isRes && (def.key === 'upscaler_sharpening' || def.key === 'gamma')) {
    const sl = formatSliderReadout(def.key, current)
    controlHtml = `
      <div class="slider-control">
        <input type="range" id="${id}" class="slider-input ${sl.isDefault ? 'is-default' : ''}"
          data-slider="${esc(def.key)}" min="${sl.min}" max="${sl.max}" step="1" value="${sl.index}"
          style="--fill:${sl.pct}%" aria-label="${esc(def.label)}"${dim.disabled ? ' disabled' : ''}>
        <span class="slider-readout ${sl.isDefault ? 'is-default' : ''}" id="slider-readout-${esc(def.key)}">${esc(sl.text)}</span>
      </div>`
  } else if (!isRes && segmentedTitleControls[def.key]) {
    const segOptions = def.key === 'frame_generation' ? frameGenerationOptions() : segmentedTitleControls[def.key]
    controlHtml = renderSegmentedHtml('setting', def.key, current, segOptions, dim.disabled)
  } else if (!isRes && isBinarySwitchDef(def)) {
    controlHtml = renderSegmentedHtml(
      'setting',
      def.key,
      current,
      [
        { value: 'default', label: 'Auto' },
        { value: 'off', label: 'Off' },
        { value: 'on', label: 'On' },
      ],
      dim.disabled,
    )
  } else {
    cellClass += ' wide'
    const defaultLabel = isRes
      ? defaultResolutionLabel()
      : def.key === 'upscaler_mode'
        ? t('Auto ({0})', t(formatChoiceLabel(defaultUpscalerMode(config.launch.console))))
        : def.defaultDetail
          ? `${t('Auto')} (${t(formatChoiceLabel(def.defaultDetail))})`
          : t('Auto')
    const choiceText = (choice: string) =>
      def.key === 'decoration_resolution_shift'
        ? t(decorationResolution.choices[choice] ?? formatChoiceLabel(choice))
        : t(formatChoiceLabel(choice))
    const opts: [string, string][] = [
      ['default', defaultLabel],
      ...choicesFor(def.key, def.choices).map(choice => [choice, choiceText(choice)] as [string, string]),
    ]
    const attr = isLaunch ? `data-option="${esc(def.key)}"` : `data-setting="${esc(def.key)}"`
    controlHtml = `
      <div class="select-wrap">
        <select id="${id}" class="select-native" ${attr}${dim.disabled ? ' disabled' : ''}>
          ${opts.map(([v, l]) => `<option value="${esc(v)}"${current === v ? ' selected' : ''}>${esc(l)}</option>`).join('')}
        </select>
        <span class="select-chevron">${icons.chevron}</span>
      </div>`
  }

  const labelText = def.key === 'decoration_resolution_shift' ? decorationResolution.label : def.label

  return `
    <div class="setting-row ${modified ? 'is-modified' : ''} ${dim.disabled ? 'is-dimmed' : ''}" data-row-key="${esc(def.key)}">
      <div class="setting-info">
        <div class="setting-label-row">
          <label class="setting-label" for="${id}">${esc(t(labelText))}</label>
          ${renderImpactTags(def.key)}
          <span class="mod-dot" title="${esc(t('Modified from default'))}"></span>
        </div>
        <p class="setting-desc">${esc(t(desc))}</p>
      </div>
      <div class="${cellClass}">
        <button type="button" class="btn sm icon-only ghost revert-btn"
          data-revert-kind="${isLaunch ? 'option' : 'setting'}" data-revert-key="${esc(def.key)}"
          title="Reset ${esc(t(labelText))}" aria-label="Reset ${esc(t(labelText))}"${dim.disabled ? ' disabled' : ''}>${icons.revert}</button>
        ${controlHtml}
      </div>
    </div>`
}

function renderLaunchFieldRow(field: LaunchFieldMeta): string {
  const id = field.control === 'dll' ? 'path-mfgUnlocker' : 'option-' + field.key
  const val = config.launch[field.key]
  const modified = isLaunchModified(field.key)
  const dim = getFieldDimState(field.key)

  let desc = dim.disabled && dim.offHint ? dim.offHint : field.description
  let extraAction = ''

  if (field.key === 'useMfgUnlocker' && !dim.disabled) {
    const stack = dlssFgStackState()
    if (stack.checked) {
      if (stack.streamlineReady && stack.mfgReady) {
        desc = 'MFG-Unlocker v1.7.3 verified — unlocks native DLSS Frame Gen (2×–4×) on RTX 20/30/40.'
      } else {
        desc = 'Requires NVIDIA Streamline + MFG-Unlocker runtimes to unlock DLSS Frame Gen on RTX 20/30/40.'
        extraAction = `<button type="button" class="btn sm primary" data-action="install-dlss-fg">${icons.download}<span>Install</span></button>`
      }
    }
  }

  if (field.control === 'dll') {
    const strVal = String(val ?? '')
    return `
      <div class="setting-row is-path-row ${modified ? 'is-modified' : ''}" data-row-key="${esc(field.key)}">
        <div class="setting-path-head">
          <div class="setting-info">
            <div class="setting-label-row">
              <label class="setting-label" for="${id}">${esc(field.label)}</label>
              <span class="mod-dot" title="Modified from default"></span>
            </div>
            <p class="setting-desc">${esc(desc)}</p>
          </div>
          <button type="button" class="btn sm icon-only ghost revert-btn"
            data-revert-kind="option" data-revert-key="${esc(field.key)}"
            title="Clear ${esc(field.label)}" aria-label="Clear ${esc(field.label)}">${icons.revert}</button>
        </div>
        <div class="path-input-group">
          <input class="input" id="${id}" data-path="mfgUnlocker" spellcheck="false"
            value="${esc(strVal)}" placeholder="Auto · uses built-in mfg/MFGUnlocker.dll" title="${esc(strVal)}">
          ${strVal ? `<button type="button" class="btn sm icon-only ghost" data-clear-path="mfgUnlocker" title="Clear override" aria-label="Clear override">${icons.close}</button>` : ''}
          <button type="button" class="btn sm" data-pick="mfgUnlocker">${icons.folder}<span>Browse</span></button>
        </div>
      </div>`
  }

  let controlHtml = ''
  let cellClass = 'setting-control-cell'

  if (field.control === 'segmented' && field.choices) {
    controlHtml = renderSegmentedHtml(
      'option',
      field.key,
      String(val),
      field.choices.map(([v, l]) => ({ value: v, label: l })),
      dim.disabled,
    )
  } else if (field.control === 'select' && field.choices) {
    cellClass += ' wide'
    controlHtml = `
      <div class="select-wrap">
        <select id="${id}" class="select-native" data-option="${esc(field.key)}"${dim.disabled ? ' disabled' : ''}>
          ${field.choices.map(([v, l]) => `<option value="${esc(v)}"${String(val) === v ? ' selected' : ''}>${esc(t(l))}</option>`).join('')}
        </select>
        <span class="select-chevron">${icons.chevron}</span>
      </div>`
  } else if (field.control === 'toggle') {
    controlHtml = `
      ${extraAction}
      <label class="switch">
        <input id="${id}" type="checkbox" data-option="${esc(field.key)}"${val ? ' checked' : ''}${dim.disabled ? ' disabled' : ''}>
        <span class="switch-track"></span>
      </label>`
  } else {
    cellClass += ' num-cell'
    controlHtml = `
      <div class="num-wrap ${field.unit ? 'has-unit' : ''}">
        <input id="${id}" class="input" type="number" data-option="${esc(field.key)}"
          value="${val == null ? '' : esc(val)}"
          ${field.min != null ? `min="${field.min}"` : ''}
          ${field.max != null ? `max="${field.max}"` : ''}
          step="${field.control === 'integer' ? '1' : 'any'}"
          placeholder="${esc(t(field.placeholder ?? ''))}"${dim.disabled ? ' disabled' : ''}>
        ${field.unit ? `<span class="num-unit">${esc(field.unit)}</span>` : ''}
      </div>`
  }

  return `
    <div class="setting-row ${modified ? 'is-modified' : ''} ${dim.disabled ? 'is-dimmed' : ''}" data-row-key="${esc(field.key)}">
      <div class="setting-info">
        <div class="setting-label-row">
          <label class="setting-label" for="${id}">${esc(t(field.label))}</label>
          ${renderImpactTags(field.key)}
          <span class="mod-dot" title="${esc(t('Modified from default'))}"></span>
        </div>
        <p class="setting-desc">${esc(t(desc))}</p>
      </div>
      <div class="${cellClass}">
        <button type="button" class="btn sm icon-only ghost revert-btn"
          data-revert-kind="option" data-revert-key="${esc(field.key)}"
          title="Reset ${esc(t(field.label))}" aria-label="Reset ${esc(t(field.label))}"${dim.disabled ? ' disabled' : ''}>${icons.revert}</button>
        ${controlHtml}
      </div>
    </div>`
}

function renderPathSettingRow(key: keyof Paths): string {
  const field = pathFields.find(f => f.key === key)!
  const val = config.paths[key]
  const st = pathStates[key]
  const dotCls = st.state === 'ok' ? 'ok' : st.state === 'optional' ? 'hollow' : 'warn'
  const stateCls = st.state === 'ok' ? 'ok' : st.state === 'optional' ? '' : 'warn'
  const clearBtn =
    field.optional && val
      ? `<button type="button" class="btn sm icon-only ghost" data-clear-path="${field.key}" title="Clear ${esc(field.label)}" aria-label="Clear ${esc(field.label)}">${icons.close}</button>`
      : ''

  return `
    <div class="setting-row is-path-row" data-path-row="${field.key}">
      <div class="setting-path-head">
        <div class="setting-info">
          <div class="setting-label-row">
            <span class="dot ${dotCls}" id="path-dot-${field.key}"></span>
            <label class="setting-label" for="path-${field.key}">${esc(field.label)}</label>
            <span class="path-state-inline ${stateCls}" id="path-state-${field.key}">${esc(st.detail)}</span>
          </div>
          <p class="setting-desc">${esc(field.help)}</p>
        </div>
      </div>
      <div class="path-input-group">
        <input class="input" id="path-${field.key}" data-path="${field.key}" spellcheck="false"
          value="${esc(val)}" placeholder="${esc(field.help)}" title="${esc(val)}">
        ${clearBtn}
        <button type="button" class="btn sm" data-pick="${field.key}">${icons.folder}<span>Browse</span></button>
      </div>
    </div>`
}

function renderFieldByKey(key: string): string {
  const def = definitions.get(key)
  if (def) return renderTitleSettingRow(def)
  const lf = launchFields.find(f => f.key === key)
  if (lf) return renderLaunchFieldRow(lf)
  return ''
}

function renderUpscalingCallout(): string {
  const nvidia = isNvidiaGpu()
  const stack = dlssFgStackState()

  if (!nvidia) {
    const intel = isIntelGpu()
    return `
      <div class="callout" role="note">
        <div class="callout-body">
          <span class="callout-icon">${icons.info}</span>
          <p class="callout-text">
            ${
              intel
                ? '<strong>Recommended Setup:</strong> Pick <strong>Low</strong> profile, then <strong>XeSS Performance</strong> + <strong>XeLL</strong> for Intel Arc UMA handhelds.'
                : '<strong>Recommended Setup:</strong> Enable <strong>FSR Quality</strong> and <strong>FSR 2× Frame Generation</strong> for smooth 60+ FPS on AMD and Intel GPUs.'
            }
          </p>
        </div>
        <div class="callout-actions">
          <button type="button" class="btn sm primary" data-action="apply-best-preset">${intel ? 'Apply XeSS 2× Setup' : 'Apply FSR 2× Setup'}</button>
        </div>
      </div>`
  }

  const needsInstall = stack.checked && (!stack.streamlineReady || !stack.mfgReady)
  return `
    <div class="callout" role="note">
      <div class="callout-body">
        <span class="callout-icon">${icons.spark}</span>
        <p class="callout-text">
          <strong>Native DLSS Frame Gen (RTX 20/30/40/50):</strong> Built-in <strong>MFG-Unlocker v1.7.3</strong> unlocks NVIDIA Streamline DLSS Frame Generation (2×–4×) + Reflex with far cleaner image quality than FSR Frame Gen.
        </p>
      </div>
      <div class="callout-actions">
        ${
          needsInstall
            ? `<button type="button" class="btn sm primary" data-action="install-dlss-fg">${icons.download}<span>Install DLSS FG + MFG</span></button>`
            : ''
        }
        <button type="button" class="btn sm ${needsInstall ? '' : 'primary'}" data-action="apply-best-preset">Apply Best RTX Setup</button>
      </div>
    </div>`
}

function renderDlssRuntimeCallouts(): string {
  if (!runtimesChecked) return ''
  const dlssAvailable = !getFieldDimState('dlssInt8').disabled
  const fg = settingValue('frame_generation')
  const fgActive = fg !== 'default' && fg !== 'off'
  const wantsXess = settingValue('upscaler') === 'xess' || (fgActive && settingValue('frame_generator') === 'xess')
  const features = [
    { enabled: wantsXess, id: 'xess', label: 'Intel XeSS 3.0.2' },
    { enabled: dlssAvailable && settingValue('ray_reconstruction') === 'on', id: 'dlss-rr', label: 'DLSS Ray Reconstruction' },
    { enabled: dlssAvailable && config.launch.dlssInt8 !== 'off', id: 'dlss-int8', label: 'DLSS INT8 Accelerator' },
  ]
  const unavailable = !config.paths.larpExe
  const disabled = unavailable || runtimeBusy || isBusyProcess() || updateInstalling
  return features
    .filter(({ enabled, id }) => enabled && packages.some(pkg => pkg.id === id && pkg.status === 'Missing'))
    .map(({ id, label }) => `
      <div class="callout" role="note">
        <div class="callout-body">
          <span class="callout-icon">${icons.info}</span>
          <p class="callout-text">Install the <strong>${esc(label)}</strong> runtime to use this setting.</p>
        </div>
        <div class="callout-actions">
          <button type="button" class="btn sm primary" data-runtime="${esc(id)}" data-unavailable="${unavailable}"${disabled ? ' disabled' : ''}>
            ${icons.download}<span>Install ${esc(label)}</span>
          </button>
        </div>
      </div>`)
    .join('')
}

async function refreshBindings(notify = false): Promise<void> {
  bindingsLoading = true
  bindingsError = undefined
  try {
    const payload = await invoke<BindingsPayload>('load_bindings', {
      bindingsPath: config.paths.bindings,
      gameDir: config.paths.gameDir,
      dataDir: config.paths.dataDir,
    })
    bindingsState = payload.bindings ?? undefined
    bindingsSource = payload.source ?? null
    bindingsPath = payload.path
    bindingsExists = payload.exists
    if (payload.error) bindingsError = payload.error
    if (notify) setNotice('Reloaded bindings.ini from disk.')
  } catch (error) {
    bindingsError = error instanceof Error ? error.message : String(error)
    if (notify) setNotice(error, true)
  } finally {
    bindingsLoading = false
    if (tab === 'Settings' && settingsTab === 'keybinds') drawSettingsTabContent()
  }
}

async function persistBindings(label = 'Saved'): Promise<void> {
  if (!bindingsState) return
  savingCount++
  updateSyncPill()
  try {
    const payload = await invoke<BindingsPayload>('save_bindings', {
      bindingsPath: config.paths.bindings,
      gameDir: config.paths.gameDir,
      dataDir: config.paths.dataDir,
      expected: bindingsSource,
      bindings: bindingsState,
    })
    bindingsState = payload.bindings ?? undefined
    bindingsSource = payload.source ?? null
    bindingsPath = payload.path
    bindingsExists = payload.exists
    bindingsError = payload.error ?? undefined
    if (!config.paths.bindings && payload.path) {
      config.paths.bindings = payload.path
      await invoke<void>('save_config', { config })
    }
    flashSaved(label)
  } catch (error) {
    setNotice(error, true)
  } finally {
    savingCount = Math.max(0, savingCount - 1)
    updateSyncPill()
  }
}

async function refreshMods(): Promise<void> {
  modsLoading = true
  modsError = null
  if (tab === 'Mods') renderPane()
  try {
    modList = await invoke<ModList>('list_mods', { config })
  } catch (error) {
    modsError = error instanceof Error ? error.message : String(error)
  } finally {
    modsLoading = false
    if (tab === 'Mods') renderPane()
  }
}

function scheduleBindingsSave(label = 'Saved', delay = 180): void {
  window.clearTimeout(bindingsSaveTimer)
  bindingsSaveTimer = window.setTimeout(() => {
    void persistBindings(label)
  }, delay)
}

function commitCapturedKey(token: string): void {
  if (!capturingBind || !bindingsState) return
  const { action, index } = capturingBind
  capturingBind = null
  const current = [...(bindingsState.keys[action] ?? [])]
  const existingIdx = current.findIndex(k => k.toLowerCase() === token.toLowerCase())
  if (index === null) {
    if (existingIdx === -1) current.push(token)
  } else {
    if (existingIdx !== -1 && existingIdx !== index) {
      current.splice(existingIdx, 1)
    }
    const targetIdx = Math.min(index, current.length)
    if (targetIdx < current.length) current[targetIdx] = token
    else current.push(token)
  }
  bindingsState.keys[action] = current
  drawSettingsTabContent()
  void persistBindings('Keybind saved')
}

function drawSettingsTabContent(): void {
  const host = el('settings-content')
  if (!host) return

  // Update underline tabs active state
  for (const btn of document.querySelectorAll<HTMLButtonElement>('[data-settings-tab]')) {
    const active = btn.dataset.settingsTab === settingsTab
    btn.setAttribute('aria-selected', String(active))
  }

  // Update Reset Tab button label/visibility and Settings profile bar
  const resetBtn = el<HTMLButtonElement>('reset-tab-btn')
  if (resetBtn) {
    resetBtn.hidden = settingsTab === 'game'
  }
  const profBar = el('settings-profile-bar')
  if (profBar) {
    profBar.hidden = settingsTab === 'keybinds' || settingsTab === 'game'
    if (!profBar.hidden) profBar.innerHTML = renderProfileControls()
  }

  if (settingsTab === 'graphics') {
    const fit = currentFit()
    host.innerHTML = `
      <div id="settings-vram-meter">${renderVramFitBarHtml(fit)}${renderVramFitHintHtml(fit)}</div>
      <div class="flat-rows">${graphicsTabFields.map(renderFieldByKey).join('')}</div>
      <div class="adv-section">
        <h3 class="adv-section-title">${esc(t('Post-Processing & Screen Effects'))}</h3>
        <div class="flat-rows">${postfxFields.map(renderFieldByKey).join('')}</div>
      </div>
      <div class="adv-section">
        <h3 class="adv-section-title">${esc(t('World & Performance'))}</h3>
        <div class="flat-rows">${worldFields.map(renderFieldByKey).join('')}</div>
      </div>`
    updateChrome()
    return
  }

  if (settingsTab === 'upscaling') {
    const fit = currentFit()
    host.innerHTML = `
      <div id="settings-vram-meter">${renderVramFitBarHtml(fit)}${renderVramFitHintHtml(fit)}</div>
      ${renderUpscalingCallout()}
      ${renderDlssRuntimeCallouts()}
      <div class="flat-rows">${upscalingTabFields.map(renderFieldByKey).join('')}</div>`
    updateChrome()
    return
  }

  if (settingsTab === 'keybinds') {
    if (!bindingsState && !bindingsLoading && !bindingsError) {
      void refreshBindings()
    }
    host.innerHTML = renderKeybindsTab({
      bindingsState,
      bindingsPath,
      bindingsExists,
      bindingsLoading,
      bindingsError,
      capturingBind,
      lookKeysOpen,
      renderFieldByKey,
    })
    return
  }

  if (settingsTab === 'game') {
    host.innerHTML = `
      <div class="flat-rows">
        ${gameTabLaunchFields.map(renderFieldByKey).join('')}
      </div>
      <div class="adv-section">
        <h3 class="adv-section-title">${esc(t('Paths & Driver Profile'))}</h3>
        <div class="flat-rows">
          ${gameTabPathKeys.map(renderPathSettingRow).join('')}
          <div class="setting-row">
            <div class="setting-info">
              <div class="setting-label-row">
                <span class="setting-label">NVIDIA Driver Shader Profile</span>
              </div>
              <p class="setting-desc">Applies NVIDIA driver profile tweaks via <code>cekcokgg nvprofile</code> (may ask for admin rights).</p>
            </div>
            <div class="setting-control-cell">
              <button type="button" class="btn sm" data-process="profile">${icons.spark}<span>Apply NV Profile</span></button>
            </div>
          </div>
        </div>
      </div>`
    updateChrome()
    return
  }

  // Advanced tab: search bar + Engine Tuning + Overrides + Untested 65 engine fields
  const words = search.toLowerCase().trim().split(/\s+/).filter(Boolean)
  const matches = (...parts: string[]): boolean => {
    if (!words.length) return true
    const hay = parts.join(' ').toLowerCase()
    return words.every(w => hay.includes(w))
  }

  const filterKeys = (keys: string[], groupLabel: string): string =>
    keys
      .map(key => {
        const def = definitions.get(key)
        if (def && matches(groupLabel, key, def.label, def.description, ...def.choices)) {
          return renderTitleSettingRow(def)
        }
        const lf = launchFields.find(f => f.key === key)
        if (lf && matches(groupLabel, key, lf.label, lf.description, ...(lf.choices?.map(c => c[1]) ?? []))) {
          return renderLaunchFieldRow(lf)
        }
        return ''
      })
      .join('')

  const engineHtml = filterKeys(advancedEngineFields, 'engine performance tuning')
  const overridesHtml =
    filterKeys(advancedOverrideFields, 'overrides entitlements mfg unlocker mods') +
    (matches('shader replacements folder override', 'shaderReplace') ? renderPathSettingRow('shaderReplace') : '') +
    (matches('native mods folder dll asi override', 'modsDir') ? renderPathSettingRow('modsDir') : '')

  const advancedDefs = [...definitions.values()].filter(def => def.advanced)
  let untestedCount = 0
  const untestedGroupsHtml = advancedGroups
    .map(group => {
      const defs = advancedDefs.filter(
        def =>
          advancedGroup(def) === group &&
          matches('untested engine graphics', group, def.key, def.label, def.description, ...def.choices),
      )
      if (!defs.length) return ''
      untestedCount += defs.length
      return `<div class="adv-group-title">${esc(group)} · ${defs.length}</div>
        <div class="flat-rows inset">${defs.map(renderTitleSettingRow).join('')}</div>`
    })
    .join('')

  let sections = ''
  if (engineHtml) {
    sections += `
      <div class="adv-section">
        <h3 class="adv-section-title">Engine &amp; Performance Tuning</h3>
        <div class="flat-rows">${engineHtml}</div>
      </div>`
  }
  if (overridesHtml) {
    sections += `
      <div class="adv-section">
        <h3 class="adv-section-title">Overrides &amp; Entitlements</h3>
        <div class="flat-rows">${overridesHtml}</div>
      </div>`
  }
  if (untestedGroupsHtml) {
    const isOpen = words.length > 0 || untestedOpen
    sections += `
      <details class="card adv-disclosure" id="advanced-disclosure"${isOpen ? ' open' : ''}>
        <summary>
          <span class="card-head-left">
            <span class="card-title">Untested Title Graphics</span>
            <span class="card-subtitle">${untestedCount} raw engine settings · host effect untested</span>
          </span>
          <span class="chevron">${icons.chevron}</span>
        </summary>
        ${untestedGroupsHtml}
      </details>`
  }

  host.innerHTML = `
    <div class="adv-search-row">
      <div class="search-wrap">
        <span class="search-icon">${icons.search}</span>
        <input type="text" class="input" id="setting-search" value="${esc(search)}"
          placeholder="Filter advanced &amp; engine settings…" autocomplete="off" spellcheck="false" aria-label="Filter advanced settings">
        <button type="button" class="search-clear" id="search-clear" data-action="clear-search" aria-label="Clear search"${search ? '' : ' hidden'}>${icons.close}</button>
      </div>
      <button type="button" class="btn sm ghost" data-action="reload-settings" title="Reload settings.ini from disk">
        ${icons.refresh}<span>Reload INI</span>
      </button>
    </div>
    ${sections || `<div class="empty-state">No advanced settings match “${esc(search.trim())}”.</div>`}`
}

function renderSettings(): string {
  return `
    <div class="settings-shell">
      <div class="tabs-row">
        <div class="underline-tabs" role="tablist" aria-label="Settings categories">
          ${settingsTabs
            .map(
              item => `<button type="button" class="underline-tab" role="tab" data-settings-tab="${item.id}" aria-selected="${settingsTab === item.id}">${esc(t(item.label))}</button>`,
            )
            .join('')}
        </div>
        <div class="settings-header-right">
          <span class="sync-pill" id="settings-sync-pill"><span class="dot ok"></span><span>${esc(t('Auto-saved'))}</span></span>
          <button type="button" class="link-btn quiet" id="reset-tab-btn" data-action="reset-tab">
            ${icons.revert}<span>${esc(t('Reset tab'))}</span>
          </button>
        </div>
      </div>
      <div class="profile-bar" id="settings-profile-bar" hidden></div>
      <div class="settings-content" id="settings-content"></div>
    </div>`
}

function syncSliderInPlace(key: string): void {
  const current = settingValue(key)
  const slider = document.querySelector<HTMLInputElement>(`input[data-slider="${CSS.escape(key)}"]`)
  if (!slider) return
  const sl = formatSliderReadout(key, current)
  slider.value = String(sl.index)
  slider.style.setProperty('--fill', `${sl.pct}%`)
  slider.classList.toggle('is-default', sl.isDefault)
  const readout = el('slider-readout-' + key)
  if (readout) {
    readout.textContent = sl.text
    readout.classList.toggle('is-default', sl.isDefault)
  }
  const row = slider.closest<HTMLElement>('.setting-row')
  if (row) row.classList.toggle('is-modified', isTitleModified(key))
}

function refreshSettingsViewPreservingFocus(): void {
  if (tab === 'Play') {
    updateQuickGraphics()
    return
  }
  if (tab !== 'Settings') return
  const activeEl = document.activeElement
  const activeKey =
    activeEl instanceof HTMLElement
      ? activeEl.id || activeEl.dataset.segKey || activeEl.dataset.option || activeEl.dataset.setting
      : undefined
  const activeSegVal = activeEl instanceof HTMLElement ? activeEl.dataset.segValue : undefined
  drawSettingsTabContent()
  if (activeKey) {
    const nextFocus = activeSegVal
      ? document.querySelector<HTMLElement>(
          `button[data-seg-key="${CSS.escape(activeKey)}"][data-seg-value="${CSS.escape(activeSegVal)}"]`,
        )
      : el(activeKey)
    nextFocus?.focus({ preventScroll: true })
  }
}

/* ============================================================================
 * RUNTIMES, CONSOLE & PALETTE STUDIO HELPERS
 * ============================================================================ */

function drawRuntimeProgress(): void {
  renderRuntimeProgress(packages, runtimeBusy, runtimeProgress)
}

function updateHomeConsoleVisibility(): void {
  const drawer = el('home-console-drawer')
  if (!drawer) return
  drawer.hidden = !process?.active && !process?.failed
}

function updateConsoleFilterCounts(): void {
  const counts = logFilterCounts(logLines)
  const cAll = el('log-count-all')
  const cGame = el('log-count-game')
  const cShaders = el('log-count-shaders')
  if (cAll) cAll.textContent = String(counts.all)
  if (cGame) cGame.textContent = String(counts.game)
  if (cShaders) cShaders.textContent = String(counts.shaders)
}

function appendConsoleLines(lines: StoredLogLine[], reset = false): void {
  const output = el('log-console')
  if (!output) return

  const matching = logFilter === 'all' ? lines : lines.filter(l => l.category === logFilter)

  if (reset) {
    output.replaceChildren()
    if (!matching.length) {
      output.innerHTML = `<div class="console-empty">No ${logFilter === 'all' ? '' : logFilter + ' '}output yet. Launch the game or prepare shaders to stream live logs.</div>`
      return
    }
  } else {
    if (!matching.length) return
    const empty = output.querySelector('.console-empty')
    if (empty) empty.remove()
  }

  const fragment = document.createDocumentFragment()
  for (const line of matching) fragment.append(createLogRowElement(line))
  output.append(fragment)

  while (output.childElementCount > MAX_LOG_LINES) {
    output.firstElementChild?.remove()
  }

  if (autoScroll) {
    output.scrollTop = output.scrollHeight
    const jump = el('jump-latest')
    if (jump) jump.hidden = true
  }
}

function drawPaletteDrawer(): void {
  renderPaletteDrawer(config.theme, tokensOpen)
}

function setPaletteOpen(next: boolean): void {
  paletteOpen = next
  const drawer = el('palette-drawer')
  const backdrop = el('drawer-backdrop')
  const trigger = el('palette-trigger')
  if (drawer) {
    drawer.classList.toggle('open', next)
    drawer.setAttribute('aria-hidden', String(!next))
  }
  if (backdrop) backdrop.classList.toggle('open', next)
  if (trigger) trigger.setAttribute('aria-expanded', String(next))

  if (next) {
    drawPaletteDrawer()
    window.setTimeout(() => {
      drawer?.querySelector<HTMLElement>('button, input')?.focus()
    }, 50)
  } else {
    trigger?.focus()
  }
}

function applyTokenColorChange(tokenKey: string, hexValue: string, fromCoreAccent = false): void {
  const normalized = normalizeHex(hexValue)
  if (!isValidHex(normalized)) return

  if (detectActivePreset(config.theme) === 'ink') {
    const inkTokens = getPreset('ink').tokens
    config.theme.colors = { ...inkTokens, ...config.theme.colors }
  }

  config.theme.colors[tokenKey] = normalized

  if (fromCoreAccent && tokenKey === 'accent') {
    const autoInk = contrastInkForHex(normalized)
    config.theme.colors['accent-fg'] = autoInk
    for (const input of document.querySelectorAll<HTMLInputElement>(
      `[data-swatch-picker="accent-fg"], [data-swatch-hex="accent-fg"]`,
    )) {
      input.value = autoInk
      input.removeAttribute('aria-invalid')
    }
  }

  for (const input of document.querySelectorAll<HTMLInputElement>(
    `[data-swatch-picker="${CSS.escape(tokenKey)}"], [data-swatch-hex="${CSS.escape(tokenKey)}"]`,
  )) {
    if (document.activeElement !== input) input.value = normalized
    input.removeAttribute('aria-invalid')
  }

  applyThemeToDocument(config.theme)
  updatePaletteTrigger()

  const activePreset = detectActivePreset(config.theme)
  const custom = hasCustomTokenOverrides(config.theme)
  for (const btn of document.querySelectorAll<HTMLButtonElement>('.preset-card[data-preset]')) {
    btn.setAttribute('aria-pressed', String(btn.dataset.preset === activePreset && !custom))
  }
  const resetBtn = el<HTMLButtonElement>('palette-reset-btn')
  if (resetBtn) {
    resetBtn.textContent = custom ? 'Reset Overrides' : 'Reset Default'
    resetBtn.disabled = !custom && activePreset === 'cekcok'
  }

  scheduleColorSave()
}

/* ============================================================================
 * Main View Renderer
 * ============================================================================ */

function renderPane(): void {
  const canvas = el('canvas')
  const pane = el('pane')
  if (!canvas || !pane) return

  canvas.classList.remove('is-console')
  pane.setAttribute('aria-labelledby', 'tab-' + tab)

  switch (tab) {
    case 'Play':
      pane.innerHTML = renderPlay()
      updateHomeConsoleVisibility()
      appendConsoleLines(logLines, true)
      wireConsoleScroll()
      break
    case 'Setup':
      pane.innerHTML = renderSetupView({
        setupChecks,
        setupLoading,
        setupBusy,
        setupResults,
        saveSources,
        dataDir: config.paths.dataDir,
      })
      break
    case 'Settings':
      pane.innerHTML = renderSettings()
      drawSettingsTabContent()
      break
    case 'Mods':
      pane.innerHTML = renderModsView({
        modList,
        modsLoading,
        modsBusy,
        modsError,
        disableNativeMods: config.launch.disableNativeMods,
      })
      break
    case 'Runtimes':
      pane.innerHTML = renderRuntimesView({
        packages,
        root: larpRootDir(),
        larpExe: config.paths.larpExe,
        runtimeBusy,
        runtimeLoading,
        runtimeProgress,
      })
      drawRuntimeProgress()
      break
  }

  updateChrome()
}

function wireConsoleScroll(): void {
  const output = el('log-console')
  if (!output) return
  output.addEventListener('scroll', () => {
    const atBottom = output.scrollHeight - output.scrollTop - output.clientHeight < 36
    const jump = el('jump-latest')
    if (!atBottom && autoScroll) {
      autoScroll = false
      const btn = el('toggle-autoscroll')
      if (btn) btn.setAttribute('aria-pressed', 'false')
      if (jump) jump.hidden = false
    } else if (atBottom && !autoScroll) {
      if (jump) jump.hidden = true
    }
  })
}

/* ============================================================================
 * Backend Data Sync & IPC Actions
 * ============================================================================ */

async function refreshReady(): Promise<void> {
  const allKeys: (keyof Paths)[] = ['gameDir', 'larpExe', 'dataDir', 'cacheDir', 'bindings', 'shaderReplace', 'modsDir']
  const requiredKeys: (keyof Paths)[] = ['gameDir', 'larpExe', 'dataDir', 'cacheDir']
  const snapshot = allKeys.map(k => config.paths[k])

  const results = await Promise.allSettled(
    allKeys.map((key, i) => invoke<void>('check_path', { key, path: snapshot[i] })),
  )

  if (allKeys.some((k, i) => config.paths[k] !== snapshot[i])) return

  const wasReady = ready
  allKeys.forEach((key, i) => {
    const field = pathFields.find(f => f.key === key)!
    const raw = snapshot[i]
    const res = results[i]
    if (res.status === 'fulfilled') {
      if (field.optional && !raw) {
        pathStates[key] = { state: 'optional', detail: key === 'shaderReplace' || key === 'modsDir' ? 'Auto' : 'Optional' }
      } else {
        pathStates[key] = { state: 'ok', detail: field.optional ? 'Active' : 'Ready' }
      }
    } else {
      const reason = String(res.reason ?? 'Invalid path')
      pathStates[key] = {
        state: raw ? 'error' : 'missing',
        detail: raw ? reason : 'Not set',
      }
    }
  })

  ready = requiredKeys.every(k => pathStates[k].state === 'ok')
  if (tab === 'Play' && (wasReady !== ready || !ready)) {
    renderPane()
  } else if (tab === 'Play') {
    updateFactsBar()
    updateChrome()
  } else if (tab === 'Settings' && (settingsTab === 'game' || settingsTab === 'advanced')) {
    drawSettingsTabContent()
    updateChrome()
  } else {
    updateChrome()
  }
}

async function refreshSettings(report = false): Promise<void> {
  if (savingCount > 0 || Object.keys(pendingSettingWrites).length > 0 || !config.paths.dataDir) {
    settingsLoaded = true
    return
  }
  const request = ++settingsRequest
  try {
    const snapshot = await invoke<Values>('load_settings', { dataDir: config.paths.dataDir })
    if (request !== settingsRequest) return
    const firstLoad = !settingsLoaded
    const changed = JSON.stringify(snapshot) !== JSON.stringify(values)
    values = snapshot
    settingsLoaded = true
    if (changed || firstLoad) {
      if (tab === 'Play') updateQuickGraphics()
      else if (tab === 'Settings') refreshSettingsViewPreservingFocus()
    }
    if (report) setNotice('Reloaded settings.ini from disk.')
  } catch (error) {
    settingsLoaded = true
    if (report && request === settingsRequest) setNotice(error, true)
  }
}

async function changePath(key: keyof Paths | 'mfgUnlocker', value: string): Promise<void> {
  const previous = key === 'mfgUnlocker' ? config.launch.mfgUnlocker : config.paths[key]
  if (value === previous) return
  const input = el<HTMLInputElement>('path-' + key)
  try {
    await invoke<void>('check_path', { key, path: value })
    if (key === 'dataDir') await flushSettingWrites()
    if (key === 'mfgUnlocker') config.launch.mfgUnlocker = value
    else config.paths[key] = value
    if (input) input.value = input.title = value
    setNotice()
    await saveConfig(key === 'mfgUnlocker' ? 'Custom MFG DLL' : pathFields.find(f => f.key === key)?.label)

    if (key === 'dataDir') {
      settingsRequest++
      values = {}
      await refreshSettings()
      if (previous) {
        setNotice(`Data folder changed. Existing saves in "${previous}" were not moved — use PC Setup → Import Saves if you want to copy them here.`)
      }
    }
    if (key === 'bindings' || key === 'gameDir') {
      bindingsState = undefined
      await refreshBindings()
    }
    if (key === 'larpExe') {
      packages = []
      runtimesChecked = false
      runtimeRequest++
      void refreshRuntimes(tab === 'Runtimes')
    }
    if (tab === 'Settings') drawSettingsTabContent()
    await refreshReady()
  } catch (error) {
    if (input && (key === 'mfgUnlocker' ? config.launch.mfgUnlocker : config.paths[key]) === previous) {
      input.value = previous
    }
    setNotice(error, true)
  }
}

async function pickPath(key: keyof Paths | 'mfgUnlocker'): Promise<void> {
  const field = pathFields.find(f => f.key === key)
  const ext = key === 'mfgUnlocker' ? 'dll' : field?.ext
  const current = key === 'mfgUnlocker' ? config.launch.mfgUnlocker : config.paths[key]
  const chosen = await open({
    title: 'Select ' + (field?.label ?? 'MFG-Unlocker DLL'),
    directory: !ext,
    multiple: false,
    defaultPath: current || undefined,
    filters: ext ? [{ name: ext.toUpperCase() + ' files', extensions: [ext] }] : undefined,
  })
  if (typeof chosen === 'string') await changePath(key, chosen)
}

async function launchProcess(kind: ProcessKind): Promise<void> {
  if (isBusyProcess() || runtimeBusy) return
  if (kind === 'play') {
    const blockers = getLaunchBlockers()
    if (blockers.length > 0) {
      const actions: NoticeAction[] = []
      if (blockers.some(b => b.kind === 'setup')) {
        actions.push({ label: 'Open PC Setup', action: 'notice-open-setup', primary: true })
      }
      if (blockers.some(b => b.kind === 'runtimes')) {
        actions.push({ label: 'Open Runtimes', action: 'notice-open-runtimes', primary: !actions.length })
      }
      setNotice(`Cannot launch yet:\n${blockers.map(b => `• ${b.label}`).join('\n')}`, true, actions)
      return
    }
  }
  starting = true
  resetLiveMetrics(kind)
  updateChrome()
  setNotice()

  try {
    await flushSettingWrites()
    await Promise.all([configQueue, settingsQueue])
    await invoke<void>('start_process', { config, kind, changes: {} })
  } catch (error) {
    telemetry.startedAt = null
    setNotice(error, true)
  } finally {
    starting = false
    updateChrome()
  }
}

async function stopProcess(): Promise<void> {
  if (stopping || !process?.active) return
  stopping = true
  updateChrome()
  try {
    await invoke<void>('stop_process')
  } catch (error) {
    stopping = false
    setNotice(error, true)
    updateChrome()
  }
}

function refreshViewsAfterRuntimeChange(upscalingOnly = false): void {
  if (tab === 'Runtimes') {
    renderPane()
  } else if (tab === 'Play') {
    updateQuickGraphics()
    updateFactsBar()
  } else if (tab === 'Settings' && (!upscalingOnly || settingsTab === 'upscaling')) {
    drawSettingsTabContent()
    updateChrome()
  } else {
    updateChrome()
  }
}

async function refreshRuntimes(rerender = true): Promise<void> {
  const request = ++runtimeRequest
  runtimeLoading = true
  if (rerender && tab === 'Runtimes') renderPane()
  try {
    const next = await invoke<Package[]>('runtime_status', { larpExe: config.paths.larpExe })
    if (request === runtimeRequest) {
      packages = next
      runtimesChecked = true
    }
  } catch (error) {
    if (request === runtimeRequest && rerender) setNotice(error, true)
  } finally {
    if (request === runtimeRequest) {
      runtimeLoading = false
      refreshViewsAfterRuntimeChange(true)
    }
  }
}

async function installRuntimeIds(ids: string[]): Promise<void> {
  if (runtimeBusy || isBusyProcess() || !config.paths.larpExe || !ids.length) return
  runtimeBusy = true
  runtimeRequest++
  runtimeLoading = false
  setNotice()
  updateChrome()

  try {
    const larpExe = config.paths.larpExe
    for (const id of ids) {
      runtimeProgress = { id, message: `Installing ${id}…`, bytes: 0, total: null }
      updateChrome()
      drawRuntimeProgress()
      packages = await invoke<Package[]>('install_runtimes', { larpExe, id })
    }
    runtimesChecked = true
    setNotice('Installed and verified DLSS Frame Gen + MFG-Unlocker runtimes.')
  } catch (error) {
    setNotice(error, true)
    await refreshRuntimes(false)
  } finally {
    runtimeBusy = false
    runtimeProgress = undefined
    refreshViewsAfterRuntimeChange()
  }
}

async function runRuntimeAction(act: string, id?: string): Promise<void> {
  if (runtimeBusy || isBusyProcess() || !config.paths.larpExe) return
  let files: string[] = []
  if (act === 'import') {
    const selection = await open({
      title: 'Import runtime files',
      multiple: true,
      filters: [{ name: 'Runtime files', extensions: ['dll', 'zip', 'nupkg', 'txt'] }],
    })
    files = Array.isArray(selection) ? selection : selection ? [selection] : []
    if (!files.length || runtimeBusy || isBusyProcess()) return
  }

  runtimeBusy = true
  runtimeRequest++
  runtimeLoading = false
  runtimeProgress = {
    id: id ?? (act === 'all' ? '' : act),
    message: 'Preparing…',
    bytes: 0,
    total: null,
  }
  updateChrome()
  drawRuntimeProgress()
  setNotice()

  try {
    const larpExe = config.paths.larpExe
    packages =
      act === 'import'
        ? await invoke<Package[]>('import_runtime', { larpExe, id, files })
        : await invoke<Package[]>('install_runtimes', { larpExe, id: act === 'all' ? null : act })
    runtimesChecked = true
    setNotice(act === 'import' ? 'Verified and imported runtime files.' : 'Runtime installation complete.')
  } catch (error) {
    setNotice(error, true)
    await refreshRuntimes(false)
  } finally {
    runtimeBusy = false
    runtimeProgress = undefined
    refreshViewsAfterRuntimeChange()
  }
}

async function openRuntimeFolderDialog(pkgId: string): Promise<void> {
  const root = larpRootDir()
  if (!root) return
  const pkg = packages.find(p => p.id === pkgId)
  const targetDir = pkg && pkg.status !== 'Missing' && pkg.folder ? `${root}\\${pkg.folder}` : root
  try {
    await open({
      title: pkg ? `${pkg.title} — ${targetDir}` : `Runtime Directory — ${root}`,
      directory: true,
      multiple: false,
      defaultPath: targetDir,
    })
  } catch {
    await open({
      title: `Runtime Directory — ${root}`,
      directory: true,
      multiple: false,
      defaultPath: root,
    })
  }
}

/* ============================================================================
 * Settings Mutation & Presets
 * ============================================================================ */

function setLaunchOptionValue(key: keyof LaunchOptions, value: string | boolean | number | null): void {
  Object.assign(config.launch, { [key]: value })
  if (key === 'console') dropNativeOnSeriesS()
  const field = launchFields.find(f => f.key === key)
  const label = key === 'resolution' ? 'Resolution' : field?.label ?? key
  const valStr =
    typeof value === 'boolean'
      ? value
        ? 'On'
        : 'Off'
      : value == null
        ? 'Default'
        : (field?.choices?.find(([v]) => v === String(value))?.[1] ?? formatChoiceLabel(String(value)))
  void saveConfig(`${label}: ${valStr}`).catch(() => undefined)
  refreshSettingsViewPreservingFocus()
}

function handleLaunchInput(target: HTMLInputElement | HTMLSelectElement, key: keyof LaunchOptions): void {
  if (!target.reportValidity()) return
  const field = launchFields.find(f => f.key === key)
  let value: string | boolean | number | null = target.value
  if (target instanceof HTMLInputElement) {
    if (target.type === 'checkbox') value = target.checked
    else if (target.type === 'number') value = target.value === '' ? null : target.valueAsNumber
  } else if (key === 'subrenderWorkers') {
    value = Number(target.value)
  }
  if (
    typeof value === 'number' &&
    (!Number.isFinite(value) || (field?.control === 'integer' && !Number.isSafeInteger(value)))
  ) {
    setNotice(`Enter a valid number for ${field?.label ?? key}.`, true)
    return
  }
  setLaunchOptionValue(key, value)
}

function applyBestPreset(): void {
  const nvidia = isNvidiaGpu()
  if (nvidia) {
    config.launch.useMfgUnlocker = true
    void saveConfig('MFG-Unlocker: On').catch(() => undefined)
    pendingSettingWrites.upscaler = 'dlss'
    pendingSettingWrites.upscaler_mode = 'quality'
    pendingSettingWrites.frame_generation = '2x'
    pendingSettingWrites.frame_generator = 'dlss'
    pendingSettingWrites.reflex = 'on'
    values.upscaler = 'dlss'
    values.upscaler_mode = 'quality'
    values.frame_generation = '2x'
    values.frame_generator = 'dlss'
    values.reflex = 'on'
    void flushSettingWrites('DLSS Quality + DLSS FG 2× + Reflex')
  } else if (isIntelGpu()) {
    pendingSettingWrites.upscaler = 'xess'
    pendingSettingWrites.upscaler_mode = 'performance'
    pendingSettingWrites.frame_generation = '2x'
    pendingSettingWrites.frame_generator = 'xess'
    values.upscaler = 'xess'
    values.upscaler_mode = 'performance'
    values.frame_generation = '2x'
    values.frame_generator = 'xess'
    void flushSettingWrites('XeSS Performance + XeSS-FG 2×')
  } else {
    pendingSettingWrites.upscaler = 'fsr'
    pendingSettingWrites.upscaler_mode = 'quality'
    pendingSettingWrites.frame_generation = '2x'
    pendingSettingWrites.frame_generator = 'fsr'
    values.upscaler = 'fsr'
    values.upscaler_mode = 'quality'
    values.frame_generation = '2x'
    values.frame_generator = 'fsr'
    void flushSettingWrites('FSR Quality + FSR FG 2×')
  }
  refreshSettingsViewPreservingFocus()
}

async function resetActiveSettingsTab(): Promise<void> {
  if (settingsTab === 'keybinds') {
    capturingBind = null
    savingCount++
    updateSyncPill()
    try {
      const payload = await invoke<BindingsPayload>('reset_bindings', {
        bindingsPath: config.paths.bindings,
        gameDir: config.paths.gameDir,
        dataDir: config.paths.dataDir,
        expected: bindingsSource,
      })
      bindingsState = payload.bindings ?? undefined
      bindingsSource = payload.source ?? null
      bindingsPath = payload.path
      bindingsExists = payload.exists
      bindingsError = payload.error ?? undefined
      if (!config.paths.bindings && payload.path) {
        config.paths.bindings = payload.path
        await invoke<void>('save_config', { config })
      }
      for (const key of controllerStickFields) {
        if (definitions.has(key)) {
          delete values[key]
          pendingSettingWrites[key] = 'default'
        }
      }
      await flushSettingWrites()
      drawSettingsTabContent()
      flashSaved('Keybinds reset')
    } catch (error) {
      setNotice(error, true)
    } finally {
      savingCount = Math.max(0, savingCount - 1)
      updateSyncPill()
    }
    return
  }

  const resetKeys = (keys: string[]) => {
    let launchChanged = false
    for (const key of keys) {
      const def = definitions.get(key)
      if (def && !def.launchOnly) {
        delete values[key]
        pendingSettingWrites[key] = 'default'
      } else if (key in boot.defaultLaunch) {
        Object.assign(config.launch, { [key]: boot.defaultLaunch[key as keyof LaunchOptions] })
        launchChanged = true
      }
    }
    return launchChanged
  }

  let launchChanged = false
  let tabLabel = ''
  if (settingsTab === 'graphics') {
    tabLabel = 'Graphics'
    launchChanged = resetKeys([...graphicsTabFields, ...postfxFields, ...worldFields])
  } else if (settingsTab === 'upscaling') {
    tabLabel = 'Upscaling & Frame Gen'
    launchChanged = resetKeys(upscalingTabFields)
  } else if (settingsTab === 'advanced') {
    tabLabel = 'Advanced'
    const allAdv = [
      ...advancedEngineFields,
      ...advancedOverrideFields,
      ...[...definitions.values()].filter(d => d.advanced).map(d => d.key),
    ]
    launchChanged = resetKeys(allAdv)
  }

  drawSettingsTabContent()
  if (launchChanged) await saveConfig(`${tabLabel} reset`)
  await flushSettingWrites(`${tabLabel} reset`)
}

/* ============================================================================
 * PC Setup
 * ============================================================================ */

let setupChecks: SetupCheck[] = []
let setupLoading = false
let setupBusy: string | null = null
let setupResults: Record<string, string> = {}
let saveSources: SaveSource[] | null = null
let savesExtra: string | null = null

async function refreshSetup(): Promise<void> {
  if (setupLoading) return
  setupLoading = true
  if (tab === 'Setup') renderPane()
  try {
    const [checks, saves] = await Promise.all([
      invoke<SetupCheck[]>('pc_checks', {
        config,
        console: config.launch.console,
        texture: settingValue('texture_detail'),
      }),
      config.paths.dataDir
        ? invoke<SaveSource[]>('find_saves', { dataDir: config.paths.dataDir, extra: savesExtra })
        : Promise.resolve([] as SaveSource[]),
    ])
    setupChecks = checks
    saveSources = saves
  } catch (error) {
    setNotice(error, true)
  } finally {
    setupLoading = false
    if (tab === 'Setup') renderPane()
    updateSetupBadge()
    updateChrome()
  }
}

function updateSetupBadge(): void {
  const badge = el('nav-badge-setup')
  if (!badge) return
  const problems = setupChecks.filter(c => c.status === 'bad' || c.status === 'warn').length
  badge.hidden = problems === 0
  badge.textContent = String(problems)
}

async function applySetupFix(id: string): Promise<boolean> {
  setupBusy = id
  if (tab === 'Setup') renderPane()
  try {
    if (id === 'preset') {
      const preset = getRecommendedPreset(hardware)
      if (preset) {
        if (config.launch.console !== preset.console) {
          config.launch.console = preset.console
          const profileLabel = preset.console === 'series-x' ? 'Xbox Series X' : 'Xbox Series S'
          await saveConfig(`Console: ${profileLabel}`)
        }
        dropNativeOnSeriesS()
        if (preset.texture !== 'default' && settingValue('texture_detail') !== preset.texture) {
          saveTitleSetting('texture_detail', preset.texture, 'Texture Detail')
          await flushSettingWrites('Recommended settings')
        }
      }
      setupResults[id] = 'Recommended settings applied.'
    } else if (id === 'gpu') {
      await invoke<void>('open_link', { name: 'larpcity-releases' })
    } else if (id === 'driver') {
      await invoke<void>('open_link', { name: 'nvidia-driver' })
    } else {
      setupResults[id] = await invoke<string>('pc_fix', { config, id })
    }
    return true
  } catch (error) {
    setupResults[id] = String(error)
    return false
  } finally {
    setupBusy = null
  }
}

async function applyAllSetupFixes(): Promise<void> {
  // Links (AMD notice, driver page) are not fixes: leave them to their buttons.
  const fixable = setupChecks.filter(c => c.fix && c.id !== 'gpu' && c.id !== 'driver')
  for (const check of fixable) await applySetupFix(check.id)
  await refreshSetup()
  const reboot = fixable.some(c => c.reboot)
  setNotice(reboot ? 'Recommended fixes applied. Restart Windows so the pagefile / GPU scheduling changes take effect.' : 'Recommended fixes applied.')
}

function selectTab(next: Tab, focus = false): void {
  if (tab !== next) {
    tab = next
    el('app-frame')?.setAttribute('data-tab', tab)
    if (notice && !notice.error) setNotice()
    renderPane()
    const canvas = el('canvas')
    if (canvas) canvas.scrollTop = 0
    if (tab === 'Settings' || tab === 'Play') void refreshSettings()
    if (tab === 'Runtimes' && !runtimeBusy) void refreshRuntimes()
    if (tab === 'Setup') void refreshSetup()
    if (tab === 'Mods') void refreshMods()
  }
  if (focus) el('tab-' + next)?.focus()
}

/* ============================================================================
 * Named Actions
 * ============================================================================ */

async function runAction(name: string, triggerBtn?: HTMLButtonElement): Promise<void> {
  switch (name) {
    case 'dismiss-notice':
      setNotice()
      break
    case 'trim-fit':
    case 'undo-fit':
    case 'dismiss-fit':
      handleVramFitAction(name)
      break
    case 'profile-import':
    case 'profile-export':
    case 'profile-rename':
    case 'profile-delete':
    case 'profile-delete-confirm':
    case 'profile-delete-cancel':
    case 'profile-cancel-edit':
      await runProfileAction(name)
      break
    case 'notice-open-setup':
      selectTab('Setup')
      break
    case 'notice-open-runtimes':
      selectTab('Runtimes')
      break
    case 'notice-open-graphics':
      settingsTab = 'graphics'
      selectTab('Settings')
      break
    case 'topbar-launch':
      if (process?.active) await stopProcess()
      else await launchProcess('play')
      break
    case 'stop-process':
      await stopProcess()
      break
    case 'rail-status':
      selectTab('Play')
      break
    case 'open-palette':
      setPaletteOpen(!paletteOpen)
      break
    case 'close-palette':
      setPaletteOpen(false)
      break
    case 'win-min':
      await getCurrentWindow().minimize()
      break
    case 'win-max':
      await getCurrentWindow().toggleMaximize()
      await syncWindowMaxState()
      break
    case 'win-close':
      await getCurrentWindow().close()
      break
    case 'palette-reset': {
      const activePreset = detectActivePreset(config.theme)
      const custom = hasCustomTokenOverrides(config.theme)
      config.theme = custom ? buildThemeForPreset(activePreset) : buildThemeForPreset('cekcok')
      applyThemeToDocument(config.theme)
      drawPaletteDrawer()
      updatePaletteTrigger()
      await saveConfig()
      break
    }
    case 'palette-copy': {
      const css = formatCssTokensSnippet(config.theme)
      await navigator.clipboard.writeText(css)
      if (triggerBtn) {
        const prev = triggerBtn.innerHTML
        triggerBtn.innerHTML = `${icons.check}<span>Copied</span>`
        window.clearTimeout(copyFeedbackTimer)
        copyFeedbackTimer = window.setTimeout(() => {
          triggerBtn.innerHTML = prev
        }, 1600)
      }
      break
    }
    case 'clear-search': {
      search = ''
      const inp = el<HTMLInputElement>('setting-search')
      if (inp) {
        inp.value = ''
        inp.focus()
      }
      drawSettingsTabContent()
      break
    }
    case 'apply-best-preset':
      applyBestPreset()
      break
    case 'install-dlss-fg': {
      const stack = dlssFgStackState()
      const toInstall = stack.missingIds.length ? stack.missingIds : ['streamline', 'mfg']
      await installRuntimeIds(toInstall)
      if (isNvidiaGpu()) {
        applyBestPreset()
      }
      break
    }
    case 'reload-settings':
      await refreshSettings(true)
      break
    case 'reload-bindings':
      capturingBind = null
      await refreshBindings(true)
      break
    case 'reset-tab':
      await resetActiveSettingsTab()
      break
    case 'refresh-runtimes':
      await refreshRuntimes()
      break
    case 'copy-runtime-dir': {
      const dir = larpRootDir()
      if (!dir) break
      await navigator.clipboard.writeText(dir)
      setNotice('Copied runtime directory path.')
      break
    }
    case 'toggle-autoscroll': {
      autoScroll = !autoScroll
      if (triggerBtn) triggerBtn.setAttribute('aria-pressed', String(autoScroll))
      if (autoScroll) {
        const output = el('log-console')
        if (output) output.scrollTop = output.scrollHeight
        const jump = el('jump-latest')
        if (jump) jump.hidden = true
      }
      break
    }
    case 'jump-latest': {
      autoScroll = true
      const toggleBtn = el('toggle-autoscroll')
      if (toggleBtn) toggleBtn.setAttribute('aria-pressed', 'true')
      const output = el('log-console')
      if (output) output.scrollTop = output.scrollHeight
      const jump = el('jump-latest')
      if (jump) jump.hidden = true
      break
    }
    case 'copy-logs': {
      const visible = filteredLogs(logLines, logFilter)
      if (!visible.length) break
      await navigator.clipboard.writeText(visible.map(formatPlainLog).join(''))
      if (triggerBtn) {
        const prev = triggerBtn.innerHTML
        triggerBtn.innerHTML = `${icons.check}<span>Copied</span>`
        window.setTimeout(() => {
          triggerBtn.innerHTML = prev
        }, 1400)
      }
      break
    }
    case 'copy-diagnostics': {
      const report = await invoke<string>('build_diagnostics', { config, linesPerSource: 40 })
      await navigator.clipboard.writeText(report)
      setNotice('Redacted diagnostics report copied to clipboard.')
      if (triggerBtn) {
        const prev = triggerBtn.innerHTML
        triggerBtn.innerHTML = `${icons.check}<span>Copied</span>`
        window.setTimeout(() => {
          triggerBtn.innerHTML = prev
        }, 1600)
      }
      break
    }
    case 'refresh-mods':
      await refreshMods()
      break
    case 'clear-logs':
      logLines = []
      updateConsoleFilterCounts()
      appendConsoleLines([], true)
      updateHomeConsoleVisibility()
      setNotice()
      break
    case 'open-logs':
      await invoke<void>('open_logs')
      break
    case 'open-appdata':
      await invoke<void>('open_appdata_folder')
      break
    case 'add-to-desktop': {
      await invoke<void>('create_desktop_shortcut')
      if (triggerBtn) {
        const prev = triggerBtn.innerHTML
        triggerBtn.innerHTML = `${icons.check}<span>Added!</span>`
        window.setTimeout(() => {
          triggerBtn.innerHTML = prev
        }, 1600)
      }
      break
    }
    case 'open-link':
      await invoke<void>('open_link', { name: triggerBtn?.dataset.link ?? '' })
      break
    case 'setup-recheck':
      setupResults = {}
      await refreshSetup()
      break
    case 'setup-fix': {
      const id = triggerBtn?.dataset.fix ?? ''
      if (id) {
        await applySetupFix(id)
        await refreshSetup()
      }
      break
    }
    case 'setup-apply-all':
      await applyAllSetupFixes()
      break
    case 'saves-browse': {
      const chosen = await open({ title: 'Select your LarpCity folder', directory: true, multiple: false })
      if (typeof chosen === 'string') {
        savesExtra = chosen
        await refreshSetup()
        if (!(saveSources ?? []).length) setNotice('No saves found in that folder (looked for data\\7952987A\\saves).', true)
      }
      break
    }
    case 'saves-import': {
      const source = triggerBtn?.dataset.source ?? ''
      if (source && config.paths.dataDir) {
        setupBusy = 'saves'
        renderPane()
        try {
          setupResults['saves:' + source] = await invoke<string>('import_saves', { source, dataDir: config.paths.dataDir })
        } catch (error) {
          setupResults['saves:' + source] = String(error)
        } finally {
          setupBusy = null
          renderPane()
        }
      }
      break
    }
    case 'check-update':
      await checkForUpdates(true)
      break
    case 'install-update':
      await installUpdate()
      break
    case 'dismiss-update':
      updateDismissed = true
      drawUpdateUi()
      break
  }
}

/* ============================================================================
 * Auto-Updater (GitHub Releases, git.gtahub.st mirror)
 * ============================================================================ */

const UPDATE_ICON_SVG = `<svg class="rail-update-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M13.5 8a5.5 5.5 0 1 1-1.35-3.6"/><path d="M13.8 2.5v2.9h-2.9"/></svg>`

function drawUpdateUi(): void {
  const version = boot?.appVersion || pkg.version
  const railBtn = el<HTMLButtonElement>('rail-update-btn')
  if (railBtn) {
    railBtn.disabled = updateChecking || updateInstalling
    railBtn.classList.toggle('has-update', Boolean(updateInfo?.updateAvailable))
    if (updateInstalling) {
      railBtn.innerHTML = `<span class="dot live"></span><span class="rail-update-label">Updating…</span>`
    } else if (updateChecking) {
      railBtn.innerHTML = `${UPDATE_ICON_SVG}<span class="rail-update-ver">v${esc(version)}</span><span class="rail-update-label">Checking…</span>`
    } else if (updateInfo?.updateAvailable) {
      railBtn.innerHTML = `<span class="dot live"></span><span class="rail-update-label">Update v${esc(updateInfo.latestVersion)}</span>`
      railBtn.title = `cekcokGG v${updateInfo.latestVersion} is available — click to install`
    } else {
      railBtn.innerHTML = `${UPDATE_ICON_SVG}<span class="rail-update-ver">v${esc(version)}</span><span class="rail-update-label">Check updates</span>`
      railBtn.title = `cekcokGG v${version} — Check for updates`
    }
  }

  const banner = el('update-banner')
  if (!banner) return
  const show = updateInstalling || (Boolean(updateInfo?.updateAvailable) && !updateDismissed)
  banner.hidden = !show
  if (!show) return

  if (updateInstalling) {
    const p = updateProgress
    const msg = p?.message || 'Preparing update…'
    const hasTotal = p?.total != null && p.total > 0
    const pct = hasTotal ? Math.min(100, Math.round((p!.bytes / p!.total!) * 100)) : null
    const detail =
      p?.stage === 'downloading' && hasTotal
        ? `${formatBytes(p.bytes)} / ${formatBytes(p.total!)} (${pct}%)`
        : p?.stage === 'downloading' && p.bytes > 0
          ? formatBytes(p.bytes)
          : ''
    banner.innerHTML = `
      <div class="update-banner-head">
        <div class="update-banner-copy">
          <strong>${esc(msg)}</strong>
          ${detail ? `<small>${esc(detail)}</small>` : ''}
        </div>
      </div>
      <div class="update-banner-track${pct == null ? ' indeterminate' : ''}">
        <div class="update-banner-fill" style="width:${pct ?? 35}%"></div>
      </div>`
    return
  }

  if (updateInfo?.updateAvailable) {
    const sizeText = updateInfo.assetSize ? ` · ${formatBytes(updateInfo.assetSize)}` : ''
    const busy = isBusyProcess() || runtimeBusy
    banner.innerHTML = `
      <div class="update-banner-head">
        <div class="update-banner-copy">
          <strong>cekcokGG v${esc(updateInfo.latestVersion)} is available</strong>
          <small>Installed v${esc(updateInfo.currentVersion)}${esc(sizeText)} · Verified with SHA-256 from ${esc(updateInfo.source ?? 'GitHub')}</small>
        </div>
        <div class="update-banner-actions">
          <button type="button" class="btn sm ghost" data-action="dismiss-update">Later</button>
          <button type="button" class="btn sm primary" data-action="install-update"${busy ? ' disabled' : ''}>
            <span>Update &amp; Restart</span>
          </button>
        </div>
      </div>`
  }
}

async function checkForUpdates(manual: boolean): Promise<void> {
  if (updateChecking || updateInstalling) return
  if (manual && updateInfo?.updateAvailable && updateDismissed) {
    updateDismissed = false
    drawUpdateUi()
    return
  }
  updateChecking = true
  drawUpdateUi()
  try {
    const info = await invoke<UpdateInfo>('check_update')
    updateInfo = info
    if (info.updateAvailable) {
      updateDismissed = false
    } else if (manual) {
      setNotice(`cekcokGG v${info.currentVersion} is up to date.`)
    }
  } catch (error) {
    if (manual) setNotice(error, true)
  } finally {
    updateChecking = false
    drawUpdateUi()
  }
}

async function installUpdate(version?: string): Promise<void> {
  if (updateInstalling) return
  if (isBusyProcess()) {
    setNotice('Stop cekcokGG before installing an update.', true)
    return
  }
  if (runtimeBusy) {
    setNotice('Wait for runtime installation to finish before updating.', true)
    return
  }
  updateInstalling = true
  updateDismissed = false
  updateProgress = { stage: 'checking', message: 'Starting update…', bytes: 0, total: null }
  updateChrome()
  try {
    await invoke<UpdateInfo>('install_update', { larpExe: config.paths.larpExe, version: version ?? null })
  } catch (error) {
    updateInstalling = false
    updateProgress = undefined
    setNotice(error, true)
    updateChrome()
  }
}

/* ============================================================================
 * Event Delegation & Keyboard Navigation
 * ============================================================================ */

function wireEvents(): void {
  app.addEventListener('click', async event => {
    const target = event.target as HTMLElement

    if (target.id === 'drawer-backdrop') {
      setPaletteOpen(false)
      return
    }

    const button = target.closest<HTMLButtonElement>('button')
    if (!button) return

    try {
      if (button.dataset.uiScale) {
        writeUiScale(button.dataset.uiScale)
        for (const b of document.querySelectorAll<HTMLButtonElement>('[data-ui-scale]')) {
          b.setAttribute('aria-pressed', String(b.dataset.uiScale === button.dataset.uiScale))
        }
        await applyUiScale()
        return
      } else if (button.dataset.kbCancel) {
        capturingBind = null
        drawSettingsTabContent()
        return
      } else if (button.dataset.kbBindEsc) {
        commitCapturedKey('Esc')
        return
      } else if (button.dataset.kbCapture) {
        const action = button.dataset.kbCapture
        const index = button.dataset.kbIndex !== undefined ? Number.parseInt(button.dataset.kbIndex, 10) : null
        capturingBind = { action, index: Number.isNaN(index as number) ? null : index }
        drawSettingsTabContent()
        return
      } else if (button.dataset.kbRemove && button.dataset.kbIndex !== undefined && bindingsState) {
        const action = button.dataset.kbRemove
        const idx = Number.parseInt(button.dataset.kbIndex, 10)
        const list = [...(bindingsState.keys[action] ?? [])]
        if (idx >= 0 && idx < list.length) {
          list.splice(idx, 1)
          bindingsState.keys[action] = list
          drawSettingsTabContent()
          void persistBindings('Keybind removed')
        }
        return
      } else if (button.dataset.kbSprint && bindingsState) {
        bindingsState.sprintMode = button.dataset.kbSprint as SprintMode
        drawSettingsTabContent()
        void persistBindings('Sprint mode saved')
        return
      } else if (button.dataset.kbPrompts && bindingsState) {
        bindingsState.prompts = button.dataset.kbPrompts as PromptStyle
        drawSettingsTabContent()
        void persistBindings('Button prompts saved')
        return
      } else if (button.dataset.kbAutocenter && bindingsState) {
        bindingsState.vehicleAutoCenter = button.dataset.kbAutocenter as AutoCenterMode
        drawSettingsTabContent()
        void persistBindings('Vehicle auto-center saved')
        return
      } else if (button.dataset.jumpSettings) {
        capturingBind = null
        settingsTab = button.dataset.jumpSettings as SettingsTab
        selectTab('Settings')
      } else if (button.dataset.tab) {
        capturingBind = null
        selectTab(button.dataset.tab as Tab)
      } else if (button.dataset.settingsTab) {
        capturingBind = null
        settingsTab = button.dataset.settingsTab as SettingsTab
        drawSettingsTabContent()
        const canvas = el('canvas')
        if (canvas) canvas.scrollTop = 0
      } else if (button.dataset.modToggle) {
        const path = button.dataset.modToggle
        const nextEnabled = button.dataset.modEnabled !== '1'
        modsBusy = `mod:${path}`
        renderPane()
        try {
          await invoke<string>('toggle_mod', { config, path, enabled: nextEnabled })
          await refreshMods()
        } finally {
          modsBusy = null
          if (tab === 'Mods') renderPane()
        }
      } else if (button.dataset.viseToggle !== undefined) {
        const nextEnabled = button.dataset.viseToggle !== '1'
        modsBusy = 'vise'
        renderPane()
        try {
          await invoke<void>('toggle_vise', { config, enabled: nextEnabled })
          await refreshMods()
        } finally {
          modsBusy = null
          if (tab === 'Mods') renderPane()
        }
      } else if (button.dataset.viseItemKind && button.dataset.viseItemName) {
        const kind = button.dataset.viseItemKind
        const name = button.dataset.viseItemName
        const nextEnabled = button.dataset.viseItemEnabled !== '1'
        modsBusy = `vise:${kind}:${name}`
        renderPane()
        try {
          await invoke<void>('toggle_vise_item', { config, kind, name, enabled: nextEnabled })
          await refreshMods()
        } finally {
          modsBusy = null
          if (tab === 'Mods') renderPane()
        }
      } else if (button.dataset.modsOpen) {
        await invoke<void>('open_mods_folder', { config, kind: button.dataset.modsOpen })
      } else if (button.dataset.action) {
        await runAction(button.dataset.action, button)
      } else if (button.dataset.pick) {
        await pickPath(button.dataset.pick as keyof Paths | 'mfgUnlocker')
      } else if (button.dataset.clearPath) {
        await changePath(button.dataset.clearPath as keyof Paths | 'mfgUnlocker', '')
      } else if (button.dataset.process) {
        await launchProcess(button.dataset.process as ProcessKind)
      } else if (button.dataset.runtime) {
        await runRuntimeAction(button.dataset.runtime, button.dataset.package)
      } else if (button.dataset.openRuntimeFolder !== undefined) {
        await openRuntimeFolderDialog(button.dataset.openRuntimeFolder)
      } else if (button.dataset.segKind && button.dataset.segKey && button.dataset.segValue !== undefined) {
        const kind = button.dataset.segKind
        const key = button.dataset.segKey
        const val = button.dataset.segValue
        if (kind === 'setting') {
          saveTitleSetting(key, val)
          refreshSettingsViewPreservingFocus()
        } else {
          setLaunchOptionValue(key as keyof LaunchOptions, val)
        }
      } else if (button.dataset.revertKind && button.dataset.revertKey) {
        const kind = button.dataset.revertKind
        const key = button.dataset.revertKey
        if (kind === 'setting') {
          saveTitleSetting(key, 'default')
          refreshSettingsViewPreservingFocus()
        } else if (key === 'mfgUnlocker') {
          await changePath('mfgUnlocker', '')
        } else {
          const defVal = boot.defaultLaunch[key as keyof LaunchOptions]
          setLaunchOptionValue(key as keyof LaunchOptions, defVal)
        }
      } else if (button.dataset.logFilter) {
        logFilter = button.dataset.logFilter as LogFilter
        for (const b of document.querySelectorAll<HTMLButtonElement>('[data-log-filter]')) {
          b.setAttribute('aria-pressed', String(b.dataset.logFilter === logFilter))
        }
        appendConsoleLines(logLines, true)
      } else if (button.dataset.preset) {
        const nextPreset = button.dataset.preset as PresetId
        config.theme = buildThemeForPreset(nextPreset)
        applyThemeToDocument(config.theme)
        drawPaletteDrawer()
        updatePaletteTrigger()
        await saveConfig()
      }
    } catch (error) {
      setNotice(error, true)
    }
  })

  app.addEventListener('change', event => {
    const target = event.target as HTMLInputElement | HTMLSelectElement
    if (target.dataset.profileSelect !== undefined) {
      if (!target.value) {
        if (tab === 'Play') {
          settingsTab = 'graphics'
          selectTab('Settings')
        }
        showProfileEditor('create')
      } else {
        void editProfile({ kind: 'select', name: target.value })
      }
    } else if (target.dataset.path) {
      void changePath(target.dataset.path as keyof Paths | 'mfgUnlocker', target.value.trim())
    } else if (target.dataset.setting) {
      saveTitleSetting(target.dataset.setting, target.value)
      refreshSettingsViewPreservingFocus()
    } else if (target.dataset.option) {
      handleLaunchInput(target, target.dataset.option as keyof LaunchOptions)
    } else if (target.dataset.kbBool && bindingsState) {
      const key = target.dataset.kbBool as
        | 'nativeAim'
        | 'invertY'
        | 'menuMouse'
        | 'keyboardDriving'
        | 'nativeActions'
        | 'wheelWeaponSwitch'
      bindingsState[key] = (target as HTMLInputElement).checked
      void persistBindings('Saved')
    } else if (target.dataset.kbNum && bindingsState) {
      const key = target.dataset.kbNum as 'aimSensitivity' | 'sensitivity'
      const parsed = Number.parseFloat(target.value)
      if (Number.isFinite(parsed) && parsed > 0) {
        bindingsState[key] =
          key === 'aimSensitivity'
            ? Math.min(0.05, Math.max(0.00005, parsed))
            : Math.min(5, Math.max(0.005, parsed))
        drawSettingsTabContent()
        void persistBindings('Sensitivity saved')
      } else {
        target.value = String(bindingsState[key])
      }
    } else if (target.dataset.swatchHex) {
      const token = target.dataset.swatchHex
      if (!isValidHex(target.value)) {
        const resolved = resolveEffectiveTokens(config.theme)
        target.value = resolved[token]
        target.removeAttribute('aria-invalid')
      }
    }
  })

  app.addEventListener('submit', event => {
    const form = event.target as HTMLFormElement | null
    if (form?.id !== 'new-profile') return
    event.preventDefault()
    const input = el<HTMLInputElement>('profile-name')
    const kind = form.dataset.kind === 'rename' ? 'rename' : 'create'
    const name = input?.value.trim() ?? ''
    if (!name) return
    form.hidden = true
    void editProfile({ kind, name })
  })

  app.addEventListener('input', event => {
    const target = event.target as HTMLInputElement

    if (target.id === 'setting-search') {
      if (!search.trim()) untestedOpen = !!el<HTMLDetailsElement>('advanced-disclosure')?.open
      search = target.value
      const caret = target.selectionStart
      drawSettingsTabContent()
      const nextInp = el<HTMLInputElement>('setting-search')
      if (nextInp) {
        nextInp.focus()
        if (caret != null) nextInp.setSelectionRange(caret, caret)
      }
    } else if (target.dataset.slider) {
      const key = target.dataset.slider
      const idx = Number.parseInt(target.value, 10)
      if (key === 'upscaler_sharpening') {
        saveTitleSetting(key, SHARPENING_STEPS[idx] ?? 'default', undefined, 180)
        syncSliderInPlace(key)
      } else if (key === 'gamma') {
        saveTitleSetting(key, String(idx), undefined, 180)
        syncSliderInPlace(key)
      }
    } else if (target.dataset.kbRange && bindingsState) {
      const key = target.dataset.kbRange as 'aimSensitivity' | 'sensitivity'
      const parsed = Number.parseFloat(target.value)
      if (Number.isFinite(parsed) && parsed > 0) {
        bindingsState[key] = parsed
        const min = Number.parseFloat(target.min)
        const max = Number.parseFloat(target.max)
        const pct = Math.max(0, Math.min(100, ((parsed - min) / (max - min)) * 100))
        target.style.setProperty('--fill', `${pct}%`)
        const numInput = document.querySelector<HTMLInputElement>(`input[data-kb-num="${key}"]`)
        if (numInput) numInput.value = String(parsed)
        scheduleBindingsSave('Sensitivity saved')
      }
    } else if (target.dataset.swatchPicker) {
      const key = target.dataset.swatchPicker
      const isCore = CORE_TOKEN_KEYS.includes(key as (typeof CORE_TOKEN_KEYS)[number])
      applyTokenColorChange(key, target.value, isCore)
    } else if (target.dataset.swatchHex) {
      const key = target.dataset.swatchHex
      if (isValidHex(target.value)) {
        const isCore = CORE_TOKEN_KEYS.includes(key as (typeof CORE_TOKEN_KEYS)[number])
        applyTokenColorChange(key, target.value, isCore)
      } else {
        target.setAttribute('aria-invalid', 'true')
      }
    }
  })

  app.addEventListener(
    'toggle',
    event => {
      const target = event.target as HTMLElement
      if (target.id === 'palette-tokens-disclosure') {
        tokensOpen = (target as HTMLDetailsElement).open
      } else if (target.id === 'advanced-disclosure') {
        untestedOpen = (target as HTMLDetailsElement).open
      } else if (target.id === 'kb-look-disclosure') {
        lookKeysOpen = (target as HTMLDetailsElement).open
      }
    },
    true,
  )

  document.addEventListener(
    'keydown',
    event => {
      if (capturingBind) {
        event.preventDefault()
        event.stopPropagation()
        if (event.key === 'Escape') {
          capturingBind = null
          drawSettingsTabContent()
          return
        }
        const token = domKeyToToken(event)
        if (token) commitCapturedKey(token)
        return
      }
      if (event.key === 'Escape' && paletteOpen) {
        event.preventDefault()
        setPaletteOpen(false)
        return
      }

    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
      event.preventDefault()
      settingsTab = 'advanced'
      if (tab !== 'Settings') selectTab('Settings')
      else drawSettingsTabContent()
      el<HTMLInputElement>('setting-search')?.focus()
      return
    }

    if (!(event.target instanceof HTMLElement) || !event.target.closest('.rail-nav[role="tablist"]')) return
    const tabIds = TABS.map(t => t.id)
    const index = tabIds.indexOf(tab)
    switch (event.key) {
      case 'ArrowUp':
      case 'ArrowLeft':
        selectTab(tabIds[(index + tabIds.length - 1) % tabIds.length], true)
        break
      case 'ArrowDown':
      case 'ArrowRight':
        selectTab(tabIds[(index + 1) % tabIds.length], true)
        break
      case 'Home':
        selectTab(tabIds[0], true)
        break
      case 'End':
        selectTab(tabIds[tabIds.length - 1], true)
        break
      default:
        return
    }
    event.preventDefault()
  }, true)

  document.addEventListener(
    'mousedown',
    event => {
      if (!capturingBind) return
      const target = event.target as HTMLElement | null
      if (target?.closest('[data-kb-cancel], [data-kb-bind-esc]')) return
      event.preventDefault()
      event.stopPropagation()
      const token = mouseButtonToToken(event.button)
      if (token) commitCapturedKey(token)
    },
    true,
  )

  document.addEventListener(
    'contextmenu',
    event => {
      if (capturingBind) {
        event.preventDefault()
      }
    },
    true,
  )

  document.addEventListener(
    'wheel',
    event => {
      if (!capturingBind || event.deltaY === 0) return
      event.preventDefault()
      event.stopPropagation()
      commitCapturedKey(event.deltaY < 0 ? 'WheelUp' : 'WheelDown')
    },
    { capture: true, passive: false },
  )

  window.addEventListener('focus', () => {
    void refreshSettings()
  })

  window.setInterval(() => {
    // Only poll settings.ini while the game is actively running (so F10 edits sync);
    // outside gameplay, window focus + Reload INI cover external edits with zero idle disk I/O.
    if (!document.hidden && process?.active && process.kind === 'play' && (tab === 'Settings' || tab === 'Play')) {
      void refreshSettings()
    }
  }, 2500)

  window.setInterval(() => {
    if (document.hidden || !process?.active || !telemetry.startedAt) return
    updateTopbarLiveChip()
    updateHeroLiveReadout()
    updateShaderDrawer()
    const statusText = el('rail-status-text')
    if (statusText && process.kind === 'play') {
      statusText.textContent = `Running · ${formatDuration(Date.now() - telemetry.startedAt)}`
    }
  }, 1000)

  document.addEventListener('visibilitychange', () => {
    if (document.hidden) return
    if (process?.active && telemetry.startedAt) {
      updateTopbarLiveChip()
      updateHeroLiveReadout()
      updateShaderDrawer()
    }
    updateConsoleFilterCounts()
    if (tab === 'Play') {
      updateHomeConsoleVisibility()
      appendConsoleLines(logLines, true)
    }
  })
}

/* ============================================================================
 * Shell Bootstrap
 * ============================================================================ */

function syncShellTranslations(): void {
  for (const item of TABS) {
    const labelEl = document.querySelector<HTMLElement>(`#tab-${item.id} .nav-label`)
    if (labelEl) labelEl.textContent = t(item.label)
  }
  const updateLabel = document.querySelector<HTMLElement>('#rail-update-btn .rail-update-label')
  if (updateLabel && !updateInfo?.updateAvailable && !updateInstalling) {
    updateLabel.textContent = t('Check updates')
  }
  const shadersSpan = document.querySelector<HTMLElement>('.actionbar [data-process="shaders"] span')
  if (shadersSpan) shadersSpan.textContent = t('Prepare Shaders')
  const drawerTitle = document.querySelector<HTMLElement>('.drawer-head-title span')
  if (drawerTitle) drawerTitle.textContent = t('Palette Studio')
}

function mountShell(): void {
  const ver = boot?.appVersion || pkg.version
  app.innerHTML = `
    <div class="app-frame cekcok-frame" id="app-frame" data-tab="${tab}">
      <div class="vice-backdrop" aria-hidden="true"></div>
      <header class="titlebar cekcok-topbar" data-tauri-drag-region>
        <div class="topbar-brand" data-tauri-drag-region aria-label="cekcokGG v${ver}">
          <div class="wordmark-emblem" data-tauri-drag-region>
            <img class="wordmark-logo" src="${brandLogoUrl}" alt="cekcokGG" width="30" height="30" draggable="false">
          </div>
          <span class="wordmark-name" data-tauri-drag-region>cekcok<em>GG</em></span>
          <button type="button" class="rail-update-btn topbar-ver-pill" id="rail-update-btn" data-action="check-update" title="Check for updates">
            ${UPDATE_ICON_SVG}
            <span class="rail-update-ver">v${ver}</span>
            <span class="rail-update-label">Check updates</span>
          </button>
        </div>

        <nav class="rail-nav topnav" role="tablist" aria-orientation="horizontal" aria-label="Primary views">
          ${TABS.map(
            item => `
            <button type="button" class="nav-item" id="tab-${item.id}" role="tab"
              data-tab="${item.id}" aria-controls="pane" aria-selected="${item.id === tab}">
              ${item.icon}
              <span class="nav-label">${item.label}</span>
              <span class="nav-meta">
                ${item.id === 'Runtimes' ? '<span class="nav-pill" id="nav-badge-runtimes" hidden>0</span>' : ''}
                ${item.id === 'Setup' ? '<span class="nav-pill" id="nav-badge-setup" hidden>0</span>' : ''}
              </span>
            </button>`,
          ).join('')}
        </nav>

        <div class="win-controls" aria-label="Window controls">
          <button type="button" class="win-btn" data-action="win-min" title="Minimize" aria-label="Minimize window">${icons.winMin}</button>
          <button type="button" class="win-btn" id="win-max-btn" data-action="win-max" title="Maximize" aria-label="Maximize window">${icons.winMax}</button>
          <button type="button" class="win-btn close" data-action="win-close" title="Close" aria-label="Close window">${icons.winClose}</button>
        </div>
      </header>

      <div class="shell cekcok-shell">
        <div class="workspace cekcok-workspace">
          <main class="canvas" id="canvas">
            <div class="canvas-inner">
              <header class="page-head">
                <h1 class="page-title" id="topbar-title">Play</h1>
                <p class="page-meta" id="topbar-meta"></p>
              </header>
              <div class="update-banner" id="update-banner" role="region" aria-label="cekcokGG update" hidden></div>
              <div class="notice" id="notice" role="status" hidden></div>
              <div id="pane" role="tabpanel"></div>
            </div>
          </main>
        </div>
      </div>

      <div class="dock-wrap">
        <footer class="actionbar cekcok-dock">
          <button type="button" class="foot-status" data-action="rail-status" title="Show details">
            <span class="dot" id="rail-status-dot"></span>
            <span class="rail-status-text" id="rail-status-text" aria-live="polite">Initializing…</span>
            <span class="live-chip" id="topbar-live-chip" hidden>
              <span class="dot live"></span>
              <span class="live-chip-label" id="topbar-live-label"></span>
            </span>
          </button>
          <button type="button" class="btn text" data-process="shaders" title="Translate and cache the game's shaders ahead of play">
            ${icons.shaders}<span>Prepare Shaders</span>
          </button>
          <button type="button" class="btn primary btn-launch" id="topbar-launch" data-action="topbar-launch">
            ${icons.play}<span>Play</span>
          </button>
        </footer>
      </div>
    </div>

    <div class="drawer-backdrop" id="drawer-backdrop"></div>
    <aside class="palette-drawer" id="palette-drawer" role="dialog" aria-label="Palette Studio" aria-hidden="true">
      <div class="drawer-head">
        <span class="drawer-head-title">${icons.palette}<span>Palette Studio</span></span>
        <button type="button" class="btn sm icon-only ghost" data-action="close-palette" aria-label="Close Palette Studio">${icons.close}</button>
      </div>
      <div class="drawer-body" id="palette-drawer-body"></div>
      <div class="drawer-foot">
        <button type="button" class="btn sm" id="palette-reset-btn" data-action="palette-reset">Reset</button>
        <button type="button" class="btn sm primary" data-action="palette-copy">${icons.copy}<span>Copy CSS Tokens</span></button>
      </div>
    </aside>`
}

async function main(): Promise<void> {
  mountShell()
  boot = await invoke<Bootstrap>('bootstrap')
  config = boot.config
  setLanguage(config.language)
  syncShellTranslations()
  definitions = new Map(boot.definitions.map(def => [def.key, def]))

  await Promise.all([
    listen<ProcessStatus>('process-status', ({ payload }) => {
      const wasActive = !!process?.active
      process = payload
      if (process.active && !wasActive) resetLiveMetrics(process.kind)
      if (!process.active) {
        stopping = false
        telemetry.startedAt = null
        if (process.failed && process.message) {
          const refined = refineFailureNotice(process.message)
          setNotice(refined.text, true, refined.actions)
        } else {
          setNotice(process.message, process.failed)
        }
        if (process.kind === 'play') void refreshSettings()
      }
      updateChrome()
    }),
    listen<LogLine[]>('process-log', ({ payload }) => {
      const ts = formatTimestamp()
      const currentKind = process?.kind
      const stamped: StoredLogLine[] = payload.map(line => {
        ingestLogMetrics(line)
        const looksShader =
          currentKind === 'shaders' ||
          /^(?:PROGRESS |programs\s+\d+|containers\s+\d+|DXIL\s+|replaced\s+\d+)/i.test(line.text.trim())
        return {
          ...line,
          category: looksShader ? 'shaders' : 'game',
          timestamp: ts,
        }
      })
      logLines.push(...stamped)
      if (logLines.length > MAX_LOG_LINES) {
        logLines.splice(0, logLines.length - MAX_LOG_LINES)
      }
      if (!document.hidden) {
        updateConsoleFilterCounts()
        if (tab === 'Play') {
          updateHomeConsoleVisibility()
          appendConsoleLines(stamped)
        }
      }
    }),
    listen<RuntimeProgress>('runtime-progress', ({ payload }) => {
      runtimeProgress = payload
      updateTopbarLiveChip()
      if (tab === 'Runtimes') drawRuntimeProgress()
    }),
    listen<UpdateProgress>('update-progress', ({ payload }) => {
      updateProgress = payload
      drawUpdateUi()
    }),
  ])

  applyThemeToDocument(config.theme)
  wireEvents()
  renderPane()
  void syncWindowMaxState()
  void applyUiScale()
  let resizeTimer: number | null = null
  window.addEventListener('resize', () => {
    if (resizeTimer !== null) window.clearTimeout(resizeTimer)
    resizeTimer = window.setTimeout(() => {
      resizeTimer = null
      void syncWindowMaxState()
      void applyUiScale()
    }, 100)
  })

  if (boot.notice) {
    setNotice(boot.notice + '\n' + boot.configPath, true)
  }

  void refreshReady()
  void refreshSettings()
  void refreshBindings()
  if (config.paths.larpExe) {
    void refreshRuntimes(false)
  }
  drawUpdateUi()
  window.setTimeout(() => {
    void checkForUpdates(false)
  }, 1200)

  // First start: open PC Setup once so new users see the recommended fixes.
  let setupSeen = true
  try {
    setupSeen = localStorage.getItem('vodka.setupSeen') === '1'
    localStorage.setItem('vodka.setupSeen', '1')
  } catch {
    // No storage: skip the first-run jump.
  }
  if (!setupSeen) selectTab('Setup')
  else void refreshSetup()

  void invoke<Hardware>('hardware_info')
    .then(result => {
      hardware = result
      hardwarePending = false
      if (tab === 'Play') {
        updateFactsBar()
        updateQuickGraphics()
        updateChrome()
      } else if (tab === 'Settings' && (settingsTab === 'graphics' || settingsTab === 'upscaling')) {
        refreshSettingsViewPreservingFocus()
      } else {
        updateChrome()
      }
      const meta = el('topbar-meta')
      if (meta && tab === 'Play') meta.textContent = getTopbarSubtitle()
    })
    .catch(error => {
      hardwarePending = false
      setNotice(error, true)
    })
}

void main().catch(error => setNotice(error, true))
