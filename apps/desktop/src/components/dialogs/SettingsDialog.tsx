import { useState, useCallback, useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import {
  SettingsMinimalisticIcon as Settings,
  Folder2Icon as Folder,
  FolderOpenIcon as FolderOpen,
  PaletteRoundIcon as Palette,
  MonitorIcon as Monitor,
  MoonIcon as Moon,
  SunIcon as Sun,
  SpeedometerMaxIcon as Gauge,
  Routing2Icon as Network,
  InfoCircleIcon as Info,
  RestartIcon as RotateCcw,
  BellIcon as Bell,
  TagIcon as Tag,
  SquareTopDownIcon as ExternalLink,
  GlobalIcon as Chrome,
  RefreshIcon as RefreshCw,
  DownloadMinimalisticIcon as Download,
  LayersIcon as Layers,
  Pen2Icon as Pencil,
  AddIcon as Plus,
  TrashBinTrashIcon as Trash2,
  KeyMinimalisticIcon as KeyRound,
  EyeIcon as Eye,
  EyeClosedIcon as EyeOff,
  SsdSquareIcon as HardDrive,
} from '@solar-icons/react/linear';
import { Loader2, MessageSquare, Languages, Type } from 'lucide-react';

import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  DialogDescription,
  DialogFooter,
} from '@/components/ui/dialog';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import { Switch } from '@/components/ui/switch';
import { ScrollArea } from '@/components/ui/scroll-area';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';

import { useUIStore } from '@/stores/ui';
import { useSettingsStore } from '@/stores/settings';
import { useCategoryStore, Category } from '@/stores/categories';
import { useCredentialsStore } from '@/stores/credentials';
import { getIconComponent } from '@/lib/categoryIcons';
import { CategoryDialog } from './CategoryDialog';
import type { Settings as SettingsType, Theme, ProxySettings, SiteCredential } from '@/types';
import { useTranslation } from 'react-i18next';
import { LOCALES } from '@/i18n/config';
import { FONTS } from '@/i18n/fonts';

// Sentinel Select value meaning "no explicit font override — follow the language".
const FONT_AUTO = 'auto';

type SettingsTab = 'downloads' | 'categories' | 'notifications' | 'appearance' | 'extensions' | 'proxy' | 'saved-logins' | 'advanced';

const tabs: { id: SettingsTab; icon: React.ReactNode }[] = [
  { id: 'downloads', icon: <Download className="h-4 w-4 shrink-0" /> },
  { id: 'appearance', icon: <Palette className="h-4 w-4 shrink-0" /> },
  { id: 'extensions', icon: <Layers className="h-4 w-4 shrink-0" /> },
  { id: 'notifications', icon: <Bell className="h-4 w-4 shrink-0" /> },
  { id: 'categories', icon: <Tag className="h-4 w-4 shrink-0" /> },
  { id: 'proxy', icon: <Network className="h-4 w-4 shrink-0" /> },
  { id: 'saved-logins', icon: <KeyRound className="h-4 w-4 shrink-0" /> },
  { id: 'advanced', icon: <Gauge className="h-4 w-4 shrink-0" /> },
];

export function SettingsDialog() {
  const { showSettingsDialog, setShowSettingsDialog, consoleLogLimits, setConsoleLogLimits } = useUIStore();
  const { settings, updateSettings, setTheme } = useSettingsStore();
  const { t } = useTranslation();
  const { categories, updateCategory, removeCategory } = useCategoryStore();
  const { credentials, loadFromBackend: loadCredentials, addCredential, updateCredential, deleteCredential } = useCredentialsStore();

  const [activeTab, setActiveTab] = useState<SettingsTab>('downloads');
  const [localSettings, setLocalSettings] = useState<SettingsType>(settings);
  const [categoryPaths, setCategoryPaths] = useState<Map<string, string>>(new Map());
  const [isSaving, setIsSaving] = useState(false);
  const [hasChanges, setHasChanges] = useState(false);
  
  // Category dialog state
  const [showCategoryDialog, setShowCategoryDialog] = useState(false);
  const [editingCategory, setEditingCategory] = useState<Category | null>(null);
  
  // Credential form state
  const [showCredentialForm, setShowCredentialForm] = useState(false);
  const [editingCredential, setEditingCredential] = useState<SiteCredential | null>(null);
  const [credentialForm, setCredentialForm] = useState({
    domain: '',
    protocol: 'https',
    username: '',
    password: '',
    notes: '',
    enabled: true,
  });
  const [showPasswords, setShowPasswords] = useState<Set<string>>(new Set());

  // Sync local settings when dialog opens or settings change
  useEffect(() => {
    if (showSettingsDialog) {
      setLocalSettings(settings);
      // Initialize category paths from categories store
      const paths = new Map<string, string>();
      categories.forEach((cat, id) => {
        paths.set(id, cat.customPath || '');
      });
      setCategoryPaths(paths);
      setHasChanges(false);
      // Load credentials when dialog opens
      loadCredentials();
    }
  }, [showSettingsDialog, settings, categories, loadCredentials]);

  // Credential form helpers
  const resetCredentialForm = useCallback(() => {
    setShowCredentialForm(false);
    setEditingCredential(null);
    setCredentialForm({ domain: '', protocol: 'https', username: '', password: '', notes: '', enabled: true });
  }, []);

  const handleEditCredential = useCallback((cred: SiteCredential) => {
    setEditingCredential(cred);
    setCredentialForm({
      domain: cred.domain,
      protocol: cred.protocol,
      username: cred.username,
      password: cred.password,
      notes: cred.notes || '',
      enabled: cred.enabled,
    });
    setShowCredentialForm(true);
  }, []);

  const handleSaveCredential = useCallback(async () => {
    if (!credentialForm.domain || !credentialForm.username || !credentialForm.password) return;
    try {
      const now = new Date().toISOString();
      if (editingCredential) {
        await updateCredential({
          ...editingCredential,
          domain: credentialForm.domain,
          protocol: credentialForm.protocol,
          username: credentialForm.username,
          password: credentialForm.password,
          notes: credentialForm.notes || null,
          enabled: credentialForm.enabled,
        });
      } else {
        await addCredential({
          id: crypto.randomUUID(),
          domain: credentialForm.domain,
          protocol: credentialForm.protocol,
          username: credentialForm.username,
          password: credentialForm.password,
          enabled: credentialForm.enabled,
          created_at: now,
          last_used_at: null,
          notes: credentialForm.notes || null,
        });
      }
      resetCredentialForm();
    } catch (err) {
      console.error('Failed to save credential:', err);
    }
  }, [credentialForm, editingCredential, addCredential, updateCredential, resetCredentialForm]);

  const togglePasswordVisibility = useCallback((id: string) => {
    setShowPasswords((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const handleChange = useCallback(
    <K extends keyof SettingsType>(key: K, value: SettingsType[K]) => {
      setLocalSettings((prev) => ({ ...prev, [key]: value }));
      setHasChanges(true);
    },
    []
  );

  const handleCategoryPathChange = useCallback((categoryId: string, path: string) => {
    setCategoryPaths(prev => {
      const newPaths = new Map(prev);
      newPaths.set(categoryId, path);
      return newPaths;
    });
    setHasChanges(true);
  }, []);

  const handleBrowseCategoryPath = useCallback(async (categoryId: string, currentPath: string) => {
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        title: t('settings.selectCategoryPathTitle'),
        defaultPath: currentPath || undefined,
      });
      if (selected && typeof selected === 'string') {
        handleCategoryPathChange(categoryId, selected);
      }
    } catch (err) {
      console.error('Failed to open directory picker:', err);
    }
  }, [handleCategoryPathChange, t]);

  const handleSave = useCallback(async () => {
    try {
      setIsSaving(true);
      // Update local store first (this persists to localStorage)
      updateSettings(localSettings);
      
      // Save category paths
      categoryPaths.forEach((path, categoryId) => {
        const category = categories.get(categoryId);
        if (category && path !== (category.customPath || '')) {
          updateCategory(categoryId, { customPath: path || undefined });
        }
      });
      
      // Try to sync with backend if in Tauri context
      const isTauri = typeof window !== 'undefined' && (window as any).__TAURI_INTERNALS__ !== undefined;
      if (isTauri) {
        try {
          await invoke('update_settings', { settings: localSettings });
        } catch (err) {
          // Backend sync failed, but local settings are saved
          console.warn('Backend settings sync failed:', err);
        }
      }
      
      setHasChanges(false);
      setShowSettingsDialog(false);
    } catch (err) {
      console.error('Failed to save settings:', err);
    } finally {
      setIsSaving(false);
    }
  }, [localSettings, categoryPaths, categories, updateSettings, updateCategory, setShowSettingsDialog]);

  const handleClose = () => {
    setShowSettingsDialog(false);
    setActiveTab('downloads');
    setLocalSettings(settings);
    setHasChanges(false);
  };

  const renderTabContent = () => {
    switch (activeTab) {
      case 'downloads':
        return (
          <div className="space-y-3.5">
            {/* Default Location Card */}
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3">
              <div className="flex items-center justify-between gap-2">
                <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                  <Folder className="h-4 w-4 text-primary" />
                  {t('settings.defaultLocation')}
                </h3>
                <div className="flex items-center gap-2">
                  <Label htmlFor="rememberPath" className="text-xs text-muted-foreground cursor-pointer">
                    {t('settings.rememberLastPath')}
                  </Label>
                  <Switch
                    id="rememberPath"
                    checked={localSettings.remember_last_path}
                    onCheckedChange={(checked: boolean) =>
                      handleChange('remember_last_path', checked)
                    }
                  />
                </div>
              </div>
              <div className="flex gap-2">
                <Input
                  value={localSettings.default_download_path}
                  onChange={(e) =>
                    handleChange('default_download_path', e.target.value)
                  }
                  placeholder={t('settings.defaultPathPlaceholder')}
                  className="flex-1 h-9 rounded-xl bg-background text-sm"
                />
                <Button
                  type="button"
                  variant="outline"
                  className="h-9 px-3 rounded-xl shrink-0 bg-background"
                  onClick={async () => {
                    const selected = await open({
                      directory: true,
                      multiple: false,
                      title: t('settings.selectDefaultLocationTitle'),
                    });
                    if (selected && typeof selected === 'string') {
                      handleChange('default_download_path', selected);
                    }
                  }}
                >
                  <FolderOpen className="h-4 w-4 me-1.5" />
                  Browse
                </Button>
              </div>
            </div>

            {/* Performance — 3-Column Bento Stat Tiles */}
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3">
              <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                <Gauge className="h-4 w-4 text-primary" />
                {t('settings.performance')}
              </h3>
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-3">
                <div className="rounded-xl border border-border/70 bg-muted/30 p-3 space-y-2">
                  <Label htmlFor="maxConcurrent" className="text-xs text-muted-foreground block">
                    {t('settings.maxConcurrent')}
                  </Label>
                  <Input
                    id="maxConcurrent"
                    type="number"
                    min={1}
                    max={10}
                    value={localSettings.max_concurrent_downloads}
                    onChange={(e) =>
                      handleChange(
                        'max_concurrent_downloads',
                        parseInt(e.target.value) || 1
                      )
                    }
                    className="h-9 rounded-lg bg-background font-semibold tabular-nums"
                  />
                </div>
                <div className="rounded-xl border border-border/70 bg-muted/30 p-3 space-y-2">
                  <div className="flex items-center justify-between gap-1">
                    <Label htmlFor="segments" className="text-xs text-muted-foreground">
                      {t('settings.defaultSegments')}
                    </Label>
                    <span className="text-[10px] rounded-full bg-background px-1.5 py-0.5 text-muted-foreground border border-border/60">
                      1–32
                    </span>
                  </div>
                  <Input
                    id="segments"
                    type="number"
                    min={1}
                    max={32}
                    value={localSettings.default_segments}
                    onChange={(e) =>
                      handleChange(
                        'default_segments',
                        Math.min(32, Math.max(1, parseInt(e.target.value) || 1))
                      )
                    }
                    className="h-9 rounded-lg bg-background font-semibold tabular-nums"
                  />
                </div>
                <div className="rounded-xl border border-border/70 bg-muted/30 p-3 space-y-2">
                  <div className="flex items-center justify-between gap-1">
                    <Label htmlFor="speedLimit" className="text-xs text-muted-foreground truncate">
                      {t('settings.speedLimitLabel')}
                    </Label>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <Input
                      id="speedLimit"
                      type="number"
                      min={0}
                      value={localSettings.global_speed_limit ? Math.round(localSettings.global_speed_limit / 1024) : 0}
                      onChange={(e) => {
                        const kbps = parseInt(e.target.value) || 0;
                        handleChange('global_speed_limit', kbps > 0 ? kbps * 1024 : null);
                      }}
                      className="h-9 rounded-lg bg-background font-semibold tabular-nums flex-1 min-w-0"
                    />
                    <span className="text-[11px] text-muted-foreground shrink-0">{t('settings.speedLimitUnit')}</span>
                  </div>
                  <p className="text-[10px] text-muted-foreground truncate">
                    {t('settings.speedLimitCurrent', {
                      current: localSettings.global_speed_limit
                        ? `${Math.round(localSettings.global_speed_limit / 1024)} ${t('settings.speedLimitUnit')}`
                        : t('downloadItem.unlimited'),
                    })}
                  </p>
                </div>
              </div>
            </div>

            {/* Retry Policy — 2-Column Bento Tiles */}
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3">
              <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                <RotateCcw className="h-4 w-4 text-primary" />
                {t('settings.retrySettings')}
              </h3>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div className="rounded-xl border border-border/70 bg-muted/30 p-3 flex items-center justify-between gap-3">
                  <div className="min-w-0">
                    <Label htmlFor="maxRetries" className="text-xs font-medium block">
                      {t('settings.maxRetries')}
                    </Label>
                    <p className="text-[11px] text-muted-foreground truncate">
                      {t('settings.maxRetriesHint')}
                    </p>
                  </div>
                  <Input
                    id="maxRetries"
                    type="number"
                    min={0}
                    max={20}
                    value={localSettings.max_retries}
                    onChange={(e) =>
                      handleChange(
                        'max_retries',
                        parseInt(e.target.value) || 0
                      )
                    }
                    className="w-20 h-9 rounded-lg bg-background font-semibold tabular-nums shrink-0"
                  />
                </div>
                <div className="rounded-xl border border-border/70 bg-muted/30 p-3 flex items-center justify-between gap-3">
                  <div className="min-w-0">
                    <Label htmlFor="retryDelay" className="text-xs font-medium block">
                      {t('settings.retryDelay')}
                    </Label>
                    <p className="text-[11px] text-muted-foreground truncate">
                      {t('settings.retryDelayHint')}
                    </p>
                  </div>
                  <Input
                    id="retryDelay"
                    type="number"
                    min={1}
                    max={300}
                    value={localSettings.retry_delay_seconds}
                    onChange={(e) =>
                      handleChange(
                        'retry_delay_seconds',
                        parseInt(e.target.value) || 30
                      )
                    }
                    className="w-20 h-9 rounded-lg bg-background font-semibold tabular-nums shrink-0"
                  />
                </div>
              </div>
            </div>

            {/* Temp Storage — 2×2 Selectable Bento Grid */}
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3">
              <div>
                <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                  <HardDrive className="h-4 w-4 text-primary" />
                  {t('settings.tempStorage.title')}
                </h3>
                <p className="text-xs text-muted-foreground mt-1">
                  {t('settings.tempStorage.description')}
                </p>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                {[
                  { value: 'auto', label: t('settings.tempStorage.auto.label'), description: t('settings.tempStorage.auto.desc') },
                  { value: 'appdata', label: t('settings.tempStorage.appdata.label'), description: t('settings.tempStorage.appdata.desc') },
                  { value: 'destination', label: t('settings.tempStorage.destination.label'), description: t('settings.tempStorage.destination.desc') },
                  { value: 'custom', label: t('settings.tempStorage.custom.label'), description: t('settings.tempStorage.custom.desc') },
                ].map((option) => {
                  const currentMode = localSettings.temp_storage?.mode || 'auto';
                  const selected = currentMode === option.value;
                  return (
                    <button
                      type="button"
                      key={option.value}
                      className={`text-start flex items-start gap-3 p-3 rounded-xl border transition-colors ${
                        selected
                          ? 'border-primary bg-primary/10'
                          : 'border-border/70 bg-muted/25 hover:border-muted-foreground/40'
                      }`}
                      onClick={() => {
                        handleChange('temp_storage', {
                          ...localSettings.temp_storage,
                          mode: option.value as NonNullable<SettingsType['temp_storage']>['mode'],
                        });
                      }}
                    >
                      <div className={`mt-0.5 h-4 w-4 shrink-0 rounded-full border-2 flex items-center justify-center ${
                        selected ? 'border-primary' : 'border-muted-foreground/50'
                      }`}>
                        {selected && <div className="h-2 w-2 rounded-full bg-primary" />}
                      </div>
                      <div className="min-w-0 flex-1">
                        <p className="font-medium text-xs">{option.label}</p>
                        <p className="text-[11px] text-muted-foreground mt-0.5 line-clamp-2">{option.description}</p>
                      </div>
                    </button>
                  );
                })}
              </div>

              {localSettings.temp_storage?.mode === 'custom' && (
                <div className="pt-1 space-y-1.5">
                  <Label htmlFor="tempCustomPath" className="text-xs text-muted-foreground">
                    {t('settings.tempStorage.customFolder')}
                  </Label>
                  <div className="flex gap-2">
                    <Input
                      id="tempCustomPath"
                      value={localSettings.temp_storage?.custom_path || ''}
                      onChange={(e) =>
                        handleChange('temp_storage', {
                          ...localSettings.temp_storage,
                          mode: 'custom',
                          custom_path: e.target.value || null,
                        })
                      }
                      placeholder={t('settings.tempStorage.customPlaceholder')}
                      className="flex-1 h-9 rounded-xl bg-background"
                    />
                    <Button
                      type="button"
                      variant="outline"
                      size="icon"
                      className="h-9 w-9 rounded-xl bg-background"
                      onClick={async () => {
                        const selected = await open({
                          directory: true,
                          multiple: false,
                          title: t('settings.tempStorage.selectCustomTitle'),
                          defaultPath: localSettings.temp_storage?.custom_path || undefined,
                        });
                        if (selected && typeof selected === 'string') {
                          handleChange('temp_storage', {
                            ...localSettings.temp_storage,
                            mode: 'custom',
                            custom_path: selected,
                          });
                        }
                      }}
                    >
                      <FolderOpen className="h-4 w-4" />
                    </Button>
                  </div>
                </div>
              )}
            </div>
          </div>
        );

      case 'appearance':
        return (
          <div className="space-y-3.5">
            {/* Theme Picker with Visual Mini-Swatches */}
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3">
              <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                <Palette className="h-4 w-4 text-primary" />
                {t('settings.theme')}
              </h3>
              <div className="grid grid-cols-3 gap-3">
                {(['light', 'dark', 'system'] as Theme[]).map((theme) => {
                  const selected = localSettings.theme === theme;
                  return (
                    <button
                      key={theme}
                      type="button"
                      onClick={() => {
                        handleChange('theme', theme);
                        setTheme(theme);
                      }}
                      className={`group flex flex-col items-center gap-2.5 rounded-2xl border p-3.5 transition-all ${
                        selected
                          ? 'border-primary bg-primary/10 ring-1 ring-primary/30'
                          : 'border-border/70 bg-muted/25 hover:border-primary/40'
                      }`}
                    >
                      <div
                        className={`w-full h-10 rounded-xl border flex items-center justify-center ${
                          theme === 'light'
                            ? 'bg-slate-100 border-slate-300 text-amber-500'
                            : theme === 'dark'
                              ? 'bg-slate-950 border-slate-800 text-blue-400'
                              : 'bg-gradient-to-r from-slate-100 via-slate-400 to-slate-950 border-border/80 text-white'
                        }`}
                      >
                        {theme === 'light' && <Sun className="h-5 w-5" />}
                        {theme === 'dark' && <Moon className="h-5 w-5" />}
                        {theme === 'system' && <Monitor className="h-5 w-5 drop-shadow" />}
                      </div>
                      <span className="text-xs font-medium">
                        {theme === 'light'
                          ? t('settings.themeLight')
                          : theme === 'dark'
                            ? t('settings.themeDark')
                            : t('settings.themeSystem')}
                      </span>
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Language & Font — 2-Column Side-by-Side */}
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3.5">
              <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-2.5">
                <Label htmlFor="language" className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                  <Languages className="h-4 w-4 text-primary" />
                  {t('settings.language')}
                </Label>
                <Select
                  value={localSettings.language || 'en'}
                  onValueChange={(code) => {
                    handleChange('language', code);
                    updateSettings({ language: code });
                  }}
                >
                  <SelectTrigger id="language" className="h-9 rounded-xl bg-background">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {LOCALES.map((l) => (
                      <SelectItem key={l.code} value={l.code}>
                        {l.nativeName}
                        {l.name !== l.nativeName ? ` (${l.name})` : ''}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <p className="text-[11px] text-muted-foreground">{t('settings.languageHint')}</p>
              </div>

              <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-2.5">
                <Label htmlFor="font" className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                  <Type className="h-4 w-4 text-primary" />
                  {t('settings.font')}
                </Label>
                <Select
                  value={localSettings.font ?? FONT_AUTO}
                  onValueChange={(value) => {
                    const font = value === FONT_AUTO ? null : value;
                    handleChange('font', font);
                    updateSettings({ font });
                  }}
                >
                  <SelectTrigger id="font" className="h-9 rounded-xl bg-background">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value={FONT_AUTO}>{t('settings.fontAuto')}</SelectItem>
                    {FONTS.map((f) => (
                      <SelectItem key={f.key} value={f.key} style={{ fontFamily: f.stack }}>
                        {f.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <p className="text-[11px] text-muted-foreground">{t('settings.fontHint')}</p>
              </div>
            </div>

            {/* System & Smart Toggles — 2-Column Bento Tile Grid */}
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3">
              <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                <Monitor className="h-4 w-4 text-primary" />
                {t('settings.system')}
              </h3>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                {[
                  {
                    id: 'minimizeToTray',
                    label: t('settings.minimizeToTray.label'),
                    hint: t('settings.minimizeToTray.hint'),
                    checked: localSettings.minimize_to_tray,
                    onChange: (c: boolean) => handleChange('minimize_to_tray', c),
                  },
                  {
                    id: 'startOnBoot',
                    label: t('settings.startOnBoot.label'),
                    hint: t('settings.startOnBoot.hint'),
                    checked: localSettings.start_on_boot,
                    onChange: (c: boolean) => handleChange('start_on_boot', c),
                  },
                  {
                    id: 'nativeProgressPopup',
                    label: t('settings.nativeProgressPopup.label'),
                    hint: t('settings.nativeProgressPopup.hint'),
                    checked: Boolean(localSettings.native_progress_popup),
                    onChange: (c: boolean) => handleChange('native_progress_popup', c),
                  },
                  {
                    id: 'keepAwake',
                    label: 'Keep PC awake while downloading',
                    hint: 'Prevent Windows from sleeping while downloads are active',
                    checked: Boolean(localSettings.keep_awake_while_downloading),
                    onChange: (c: boolean) => handleChange('keep_awake_while_downloading', c),
                  },
                  {
                    id: 'clipboardMonitor',
                    label: 'Smart clipboard monitor',
                    hint: 'Prompt to download when copying a supported URL',
                    checked: Boolean(localSettings.clipboard_monitor),
                    onChange: (c: boolean) => handleChange('clipboard_monitor', c),
                  },
                  {
                    id: 'domainSubfolder',
                    label: 'Auto-subfolder by domain',
                    hint: 'Group downloads under site folders (e.g., github.com)',
                    checked: Boolean(localSettings.auto_subfolder_by_domain),
                    onChange: (c: boolean) => handleChange('auto_subfolder_by_domain', c),
                  },
                ].map((item) => (
                  <div
                    key={item.id}
                    className="flex items-start justify-between gap-3 rounded-xl border border-border/70 bg-muted/25 p-3"
                  >
                    <div className="space-y-0.5 min-w-0">
                      <Label htmlFor={item.id} className="text-xs font-medium cursor-pointer block leading-snug">
                        {item.label}
                      </Label>
                      <p className="text-[11px] text-muted-foreground leading-snug">
                        {item.hint}
                      </p>
                    </div>
                    <Switch
                      id={item.id}
                      className="shrink-0 mt-0.5"
                      checked={item.checked}
                      onCheckedChange={item.onChange}
                    />
                  </div>
                ))}
              </div>
            </div>
          </div>
        );

      case 'categories':
        return (
          <div className="space-y-3.5">
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 flex items-center justify-between gap-3">
              <div className="min-w-0">
                <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                  <Tag className="h-4 w-4 text-primary" />
                  {t('settings.categoriesTitle')}
                </h3>
                <p className="text-xs text-muted-foreground mt-0.5">
                  {t('settings.categoriesDesc')}
                </p>
              </div>
              <Button
                type="button"
                size="sm"
                className="rounded-full shrink-0 px-4"
                onClick={() => {
                  setEditingCategory(null);
                  setShowCategoryDialog(true);
                }}
              >
                <Plus className="h-4 w-4 me-1" />
                {t('settings.newCategory')}
              </Button>
            </div>

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              {Array.from(categories.values()).map((category) => {
                const IconComponent = getIconComponent(category.icon);
                const currentPath = categoryPaths.get(category.id) || '';
                return (
                  <div
                    key={category.id}
                    className="rounded-2xl border border-border/80 bg-card/90 p-3.5 flex flex-col gap-3"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="flex items-center gap-2.5 min-w-0">
                        <div
                          className="h-9 w-9 shrink-0 rounded-xl flex items-center justify-center border border-border/40"
                          style={{ backgroundColor: category.color + '20' }}
                        >
                          <IconComponent className="h-4 w-4" style={{ color: category.color }} />
                        </div>
                        <div className="min-w-0">
                          <span className="text-sm font-semibold block truncate">{category.name}</span>
                          <p className="text-[11px] text-muted-foreground truncate">
                            {category.extensions.length > 0
                              ? category.extensions.slice(0, 6).join(', ') + (category.extensions.length > 6 ? '…' : '')
                              : t('settings.noExtensions')}
                          </p>
                        </div>
                      </div>
                      <div className="flex items-center gap-0.5 shrink-0">
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="h-7 w-7 rounded-lg"
                          onClick={() => {
                            setEditingCategory(category);
                            setShowCategoryDialog(true);
                          }}
                          title={t('settings.editCategory')}
                        >
                          <Pencil className="h-3.5 w-3.5" />
                        </Button>
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="h-7 w-7 rounded-lg text-destructive hover:text-destructive"
                          onClick={() => {
                            if (confirm(t('settings.deleteCategoryConfirm', { name: category.name }))) {
                              removeCategory(category.id);
                            }
                          }}
                          title={t('settings.deleteCategory')}
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </Button>
                      </div>
                    </div>
                    <div className="flex gap-1.5">
                      <Input
                        value={currentPath}
                        onChange={(e) => handleCategoryPathChange(category.id, e.target.value)}
                        placeholder={t('settings.categoryPathPlaceholder')}
                        className="flex-1 min-w-0 text-xs h-8 rounded-xl bg-background"
                      />
                      <Button
                        type="button"
                        variant="outline"
                        size="icon"
                        className="h-8 w-8 rounded-xl shrink-0 bg-background"
                        onClick={() => handleBrowseCategoryPath(category.id, currentPath)}
                      >
                        <FolderOpen className="h-3.5 w-3.5" />
                      </Button>
                      {currentPath && (
                        <Button
                          type="button"
                          variant="ghost"
                          size="icon"
                          className="h-8 w-8 rounded-xl shrink-0"
                          onClick={() => handleCategoryPathChange(category.id, '')}
                          title={t('settings.resetToDefault')}
                        >
                          <RotateCcw className="h-3.5 w-3.5" />
                        </Button>
                      )}
                    </div>
                  </div>
                );
              })}
              {categories.size === 0 && (
                <div className="sm:col-span-2 rounded-2xl border border-dashed border-border p-10 text-center text-muted-foreground">
                  <Tag className="h-8 w-8 mx-auto mb-2 opacity-50" />
                  <p className="text-sm font-medium">{t('settings.noCategoriesTitle')}</p>
                  <p className="text-xs mt-1">{t('settings.noCategoriesHint')}</p>
                </div>
              )}
            </div>
          </div>
        );

      case 'notifications':
        return (
          <div className="space-y-3.5">
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3.5">
              {/* System Notifications Card */}
              <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3">
                <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                  <Bell className="h-4 w-4 text-primary" />
                  {t('settings.notificationSettings')}
                </h3>
                <div className="space-y-2">
                  {[
                    {
                      id: 'notifyOnComplete',
                      label: t('settings.notifyComplete.label'),
                      hint: t('settings.notifyComplete.hint'),
                      checked: localSettings.notify_on_complete,
                      onChange: (c: boolean) => handleChange('notify_on_complete', c),
                    },
                    {
                      id: 'notifyOnError',
                      label: t('settings.notifyFailed.label'),
                      hint: t('settings.notifyFailed.hint'),
                      checked: localSettings.notify_on_error,
                      onChange: (c: boolean) => handleChange('notify_on_error', c),
                    },
                    {
                      id: 'notifySound',
                      label: t('settings.notifySound.label'),
                      hint: t('settings.notifySound.hint'),
                      checked: localSettings.notify_sound,
                      onChange: (c: boolean) => handleChange('notify_sound', c),
                    },
                  ].map((item) => (
                    <div key={item.id} className="flex items-start justify-between gap-3 rounded-xl border border-border/70 bg-muted/25 p-3">
                      <div className="space-y-0.5 min-w-0">
                        <Label htmlFor={item.id} className="text-xs font-medium cursor-pointer block">{item.label}</Label>
                        <p className="text-[11px] text-muted-foreground">{item.hint}</p>
                      </div>
                      <Switch id={item.id} checked={item.checked} onCheckedChange={item.onChange} className="shrink-0 mt-0.5" />
                    </div>
                  ))}
                </div>
              </div>

              {/* In-App Toasts Card */}
              <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3">
                <div>
                  <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                    <MessageSquare className="h-4 w-4 text-primary" />
                    {t('settings.inAppToasts')}
                  </h3>
                  <p className="text-[11px] text-muted-foreground mt-0.5">{t('settings.inAppToastsDesc')}</p>
                </div>
                <div className="space-y-2">
                  {[
                    {
                      id: 'toastShowSuccess',
                      label: t('settings.toastSuccess.label'),
                      hint: t('settings.toastSuccess.hint'),
                      checked: localSettings.toast_show_success,
                      onChange: (c: boolean) => handleChange('toast_show_success', c),
                    },
                    {
                      id: 'toastShowError',
                      label: t('settings.toastError.label'),
                      hint: t('settings.toastError.hint'),
                      checked: localSettings.toast_show_error,
                      onChange: (c: boolean) => handleChange('toast_show_error', c),
                    },
                    {
                      id: 'toastShowInfo',
                      label: t('settings.toastInfo.label'),
                      hint: t('settings.toastInfo.hint'),
                      checked: localSettings.toast_show_info,
                      onChange: (c: boolean) => handleChange('toast_show_info', c),
                    },
                  ].map((item) => (
                    <div key={item.id} className="flex items-start justify-between gap-3 rounded-xl border border-border/70 bg-muted/25 p-3">
                      <div className="space-y-0.5 min-w-0">
                        <Label htmlFor={item.id} className="text-xs font-medium cursor-pointer block">{item.label}</Label>
                        <p className="text-[11px] text-muted-foreground">{item.hint}</p>
                      </div>
                      <Switch id={item.id} checked={item.checked} onCheckedChange={item.onChange} className="shrink-0 mt-0.5" />
                    </div>
                  ))}
                </div>
              </div>
            </div>

            {/* Updates Strip Card */}
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 flex items-center justify-between gap-4">
              <div className="flex items-center gap-3 min-w-0">
                <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-primary/10 text-primary">
                  <RefreshCw className="h-4 w-4" />
                </div>
                <div className="min-w-0">
                  <Label htmlFor="autoCheckUpdates" className="text-xs font-semibold cursor-pointer block">
                    {t('settings.autoCheckUpdates.label')}
                  </Label>
                  <p className="text-[11px] text-muted-foreground truncate">
                    {t('settings.autoCheckUpdates.hint')}
                  </p>
                </div>
              </div>
              <Switch
                id="autoCheckUpdates"
                checked={localSettings.auto_check_updates}
                onCheckedChange={(checked: boolean) =>
                  handleChange('auto_check_updates', checked)
                }
              />
            </div>
          </div>
        );

      case 'extensions':
        return (
          <div className="space-y-3.5">
            {/* Section Header Banner */}
            <div className="flex flex-wrap items-center justify-between gap-2 px-1">
              <div>
                <h3 className="text-sm font-semibold flex items-center gap-2">
                  <Layers className="h-4 w-4 text-primary" />
                  {t('settings.browserExtensions')}
                </h3>
                <p className="text-xs text-muted-foreground mt-0.5">
                  {t('settings.browserExtensionsDesc')}
                </p>
              </div>
              <span className="inline-flex items-center gap-1.5 rounded-full border border-emerald-500/25 bg-emerald-500/10 px-2.5 py-1 text-[11px] font-medium text-emerald-500">
                <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" />
                Port {localSettings.browser_integration_port}
              </span>
            </div>

            {/* 2-Column Browser Bento Cards */}
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3.5">
              {/* Chromium Card */}
              <div className="rounded-2xl border border-border/80 bg-card/90 p-5 flex flex-col justify-between gap-4">
                <div className="flex items-start gap-3.5">
                  <div className="h-11 w-11 shrink-0 rounded-2xl bg-primary/15 border border-primary/25 text-primary flex items-center justify-center">
                    <Chrome className="h-5 w-5" />
                  </div>
                  <div className="min-w-0">
                    <p className="text-sm font-semibold">{t('settings.chromeTitle')}</p>
                    <p className="text-xs text-muted-foreground mt-0.5">{t('settings.chromeDesc')}</p>
                    <div className="flex flex-wrap gap-1 mt-2">
                      {['Chrome', 'Edge', 'Brave', 'Opera'].map((b) => (
                        <span key={b} className="rounded-md bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                          {b}
                        </span>
                      ))}
                    </div>
                  </div>
                </div>
                <Button
                  variant="outline"
                  size="sm"
                  className="w-full rounded-full h-9 bg-background"
                  onClick={() => {
                    invoke('open_extension_folder').catch(() => {});
                  }}
                >
                  <ExternalLink className="h-3.5 w-3.5 me-2" />
                  {t('settings.download')}
                </Button>
              </div>

              {/* Firefox Card */}
              <div className="rounded-2xl border border-border/80 bg-card/90 p-5 flex flex-col justify-between gap-4">
                <div className="flex items-start gap-3.5">
                  <div className="h-11 w-11 shrink-0 rounded-2xl bg-orange-500/15 border border-orange-500/25 text-orange-500 flex items-center justify-center">
                    <svg className="h-5 w-5" viewBox="0 0 24 24" fill="currentColor">
                      <path d="M12 2C6.48 2 2 6.48 2 12s4.48 10 10 10 10-4.48 10-10S17.52 2 12 2zm-1 17.93c-3.95-.49-7-3.85-7-7.93 0-.62.08-1.21.21-1.79L9 15v1c0 1.1.9 2 2 2v1.93zm6.9-2.54c-.26-.81-1-1.39-1.9-1.39h-1v-3c0-.55-.45-1-1-1H8v-2h2c.55 0 1-.45 1-1V7h2c1.1 0 2-.9 2-2v-.41c2.93 1.19 5 4.06 5 7.41 0 2.08-.8 3.97-2.1 5.39z"/>
                    </svg>
                  </div>
                  <div className="min-w-0">
                    <p className="text-sm font-semibold">{t('settings.firefoxTitle')}</p>
                    <p className="text-xs text-muted-foreground mt-0.5">{t('settings.firefoxDesc')}</p>
                    <div className="flex flex-wrap gap-1 mt-2">
                      {['Firefox', 'Zen', 'Floorp'].map((b) => (
                        <span key={b} className="rounded-md bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
                          {b}
                        </span>
                      ))}
                    </div>
                  </div>
                </div>
                <Button
                  variant="outline"
                  size="sm"
                  className="w-full rounded-full h-9 bg-background"
                  onClick={() => {
                    invoke('open_extension_folder').catch(() => {});
                  }}
                >
                  <ExternalLink className="h-3.5 w-3.5 me-2" />
                  {t('settings.download')}
                </Button>
              </div>
            </div>

            {/* Setup & Video Guide Accent Strip */}
            <div className="rounded-2xl border border-primary/25 bg-primary/5 p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
              <div className="flex items-start gap-3 min-w-0">
                <div className="h-9 w-9 shrink-0 rounded-xl bg-primary/15 text-primary flex items-center justify-center">
                  <Info className="h-4 w-4" />
                </div>
                <div className="min-w-0">
                  <p className="text-sm font-semibold">{t('onboarding.extensionTitle')}</p>
                  <p className="text-xs text-muted-foreground mt-0.5">{t('onboarding.extensionDesc')}</p>
                </div>
              </div>
              <Button
                size="sm"
                className="rounded-full shrink-0 px-4"
                onClick={() => {
                  setShowSettingsDialog(false);
                  useUIStore.getState().openWelcomeDialog(true);
                }}
              >
                {t('onboarding.watchGuide')}
              </Button>
            </div>

            {/* Integration Port Bento Card */}
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 flex flex-col sm:flex-row sm:items-center justify-between gap-4">
              <div className="flex items-start gap-3 min-w-0">
                <div className="h-9 w-9 shrink-0 rounded-xl bg-muted text-muted-foreground flex items-center justify-center">
                  <Network className="h-4 w-4" />
                </div>
                <div className="min-w-0">
                  <Label htmlFor="browserPort" className="text-sm font-semibold block">
                    {t('settings.integrationSettings')}
                  </Label>
                  <p className="text-xs text-muted-foreground mt-0.5">
                    {t('settings.integrationPortHint')}
                  </p>
                </div>
              </div>
              <div className="flex items-center gap-2 shrink-0">
                <Input
                  id="browserPort"
                  type="number"
                  min={1024}
                  max={65535}
                  value={localSettings.browser_integration_port}
                  onChange={(e) =>
                    handleChange(
                      'browser_integration_port',
                      parseInt(e.target.value) || 7899
                    )
                  }
                  className="w-24 h-9 rounded-xl bg-background font-semibold tabular-nums text-center"
                />
                <span className="rounded-full border border-border/70 bg-muted/50 px-2.5 py-1 text-[11px] text-muted-foreground whitespace-nowrap">
                  {t('settings.integrationPortDefault')}
                </span>
              </div>
            </div>
          </div>
        );

      case 'proxy':
        return (
          <div className="space-y-3.5">
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3">
              <div>
                <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                  <Network className="h-4 w-4 text-primary" />
                  {t('settings.proxyConfiguration')}
                </h3>
                <p className="text-xs text-muted-foreground mt-0.5">
                  {t('settings.proxyConfigDesc')}
                </p>
              </div>

              {/* 3-Column Proxy Mode Cards */}
              <div className="grid grid-cols-1 sm:grid-cols-3 gap-2.5">
                {[
                  { value: 'system', label: t('settings.proxySystem.label'), description: t('settings.proxySystem.desc') },
                  { value: 'none', label: t('settings.proxyNone.label'), description: t('settings.proxyNone.desc') },
                  { value: 'manual', label: t('settings.proxyManual.label'), description: t('settings.proxyManual.desc') },
                ].map((option) => {
                  const selected = (localSettings.proxy?.mode || 'system') === option.value;
                  return (
                    <button
                      type="button"
                      key={option.value}
                      className={`text-start flex flex-col gap-1.5 p-3.5 rounded-xl border transition-colors ${
                        selected
                          ? 'border-primary bg-primary/10'
                          : 'border-border/70 bg-muted/25 hover:border-muted-foreground/40'
                      }`}
                      onClick={() => {
                        const newProxy = {
                          ...localSettings.proxy,
                          mode: option.value,
                        };
                        handleChange('proxy', newProxy as ProxySettings);
                      }}
                    >
                      <div className="flex items-center justify-between gap-2">
                        <p className="font-semibold text-xs">{option.label}</p>
                        <div className={`h-4 w-4 rounded-full border-2 flex items-center justify-center shrink-0 ${
                          selected ? 'border-primary' : 'border-muted-foreground/50'
                        }`}>
                          {selected && <div className="h-2 w-2 rounded-full bg-primary" />}
                        </div>
                      </div>
                      <p className="text-[11px] text-muted-foreground leading-snug">{option.description}</p>
                    </button>
                  );
                })}
              </div>
            </div>

            {localSettings.proxy?.mode === 'manual' && (
              <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-3.5">
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <div className="space-y-1.5">
                    <Label htmlFor="httpProxy" className="text-xs">{t('settings.httpProxy')}</Label>
                    <Input
                      id="httpProxy"
                      type="text"
                      placeholder={t('settings.proxyExamplePlaceholder')}
                      value={localSettings.proxy?.http_proxy || ''}
                      onChange={(e) => {
                        const newProxy = {
                          ...localSettings.proxy,
                          http_proxy: e.target.value || undefined,
                        };
                        handleChange('proxy', newProxy as ProxySettings);
                      }}
                      className="h-9 rounded-xl bg-background"
                    />
                    <p className="text-[11px] text-muted-foreground">{t('settings.httpProxyHint')}</p>
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="httpsProxy" className="text-xs">{t('settings.httpsProxy')}</Label>
                    <Input
                      id="httpsProxy"
                      type="text"
                      placeholder={t('settings.proxyExamplePlaceholder')}
                      value={localSettings.proxy?.https_proxy || ''}
                      onChange={(e) => {
                        const newProxy = {
                          ...localSettings.proxy,
                          https_proxy: e.target.value || undefined,
                        };
                        handleChange('proxy', newProxy as ProxySettings);
                      }}
                      className="h-9 rounded-xl bg-background"
                    />
                    <p className="text-[11px] text-muted-foreground">{t('settings.httpsProxyHint')}</p>
                  </div>
                </div>

                <div className="space-y-1.5">
                  <Label htmlFor="noProxy" className="text-xs">{t('settings.bypassProxy')}</Label>
                  <Input
                    id="noProxy"
                    type="text"
                    placeholder={t('settings.bypassProxyPlaceholder')}
                    value={localSettings.proxy?.no_proxy || ''}
                    onChange={(e) => {
                      const newProxy = {
                        ...localSettings.proxy,
                        no_proxy: e.target.value || undefined,
                      };
                      handleChange('proxy', newProxy as ProxySettings);
                    }}
                    className="h-9 rounded-xl bg-background"
                  />
                  <p className="text-[11px] text-muted-foreground">{t('settings.bypassProxyHint')}</p>
                </div>

                <div className="pt-2 border-t border-border/60 space-y-2.5">
                  <h4 className="text-xs font-semibold text-muted-foreground">{t('settings.proxyAuth')}</h4>
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                    <div className="space-y-1.5">
                      <Label htmlFor="proxyUsername" className="text-xs">{t('settings.username')}</Label>
                      <Input
                        id="proxyUsername"
                        type="text"
                        placeholder={t('settings.usernamePlaceholder')}
                        value={localSettings.proxy?.username || ''}
                        onChange={(e) => {
                          const newProxy = {
                            ...localSettings.proxy,
                            username: e.target.value || undefined,
                          };
                          handleChange('proxy', newProxy as ProxySettings);
                        }}
                        className="h-9 rounded-xl bg-background"
                      />
                    </div>
                    <div className="space-y-1.5">
                      <Label htmlFor="proxyPassword" className="text-xs">{t('settings.password')}</Label>
                      <Input
                        id="proxyPassword"
                        type="password"
                        placeholder={t('settings.passwordPlaceholder')}
                        value={localSettings.proxy?.password || ''}
                        onChange={(e) => {
                          const newProxy = {
                            ...localSettings.proxy,
                            password: e.target.value || undefined,
                          };
                          handleChange('proxy', newProxy as ProxySettings);
                        }}
                        className="h-9 rounded-xl bg-background"
                      />
                    </div>
                  </div>
                </div>
              </div>
            )}
          </div>
        );

      case 'advanced':
        return (
          <div className="space-y-3.5">
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 space-y-4">
              <div className="flex items-start justify-between gap-4">
                <div className="flex items-start gap-3">
                  <div className="h-9 w-9 shrink-0 rounded-xl bg-primary/10 text-primary flex items-center justify-center">
                    <Info className="h-4 w-4" />
                  </div>
                  <div>
                    <Label htmlFor="devMode" className="text-sm font-semibold cursor-pointer block">
                      {t('settings.devMode.label')}
                    </Label>
                    <p className="text-xs text-muted-foreground mt-0.5">
                      {t('settings.devMode.hint')}
                    </p>
                  </div>
                </div>
                <Switch
                  id="devMode"
                  checked={localSettings.dev_mode}
                  onCheckedChange={(checked: boolean) =>
                    handleChange('dev_mode', checked)
                  }
                />
              </div>

              {localSettings.dev_mode && (
                <div className="pt-3 border-t border-border/60 space-y-2.5">
                  <Label className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                    {t('settings.consoleLogLimits')}
                  </Label>
                  <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
                    {[
                      { id: 'logLimitInfo', label: t('settings.logInfo'), value: consoleLogLimits.info, key: 'info' as const },
                      { id: 'logLimitWarn', label: t('settings.logWarn'), value: consoleLogLimits.warn, key: 'warn' as const },
                      { id: 'logLimitError', label: t('settings.logError'), value: consoleLogLimits.error, key: 'error' as const },
                      { id: 'logLimitDebug', label: t('settings.logDebug'), value: consoleLogLimits.debug, key: 'debug' as const },
                    ].map((log) => (
                      <div key={log.id} className="rounded-xl border border-border/70 bg-muted/30 p-2.5 space-y-1.5">
                        <Label htmlFor={log.id} className="text-[11px] text-muted-foreground block">
                          {log.label}
                        </Label>
                        <Input
                          id={log.id}
                          type="number"
                          min={10}
                          max={1000}
                          value={log.value}
                          onChange={(e) => setConsoleLogLimits({ [log.key]: parseInt(e.target.value) || 100 })}
                          className="h-8 rounded-lg bg-background text-xs font-semibold tabular-nums"
                        />
                      </div>
                    ))}
                  </div>
                  <p className="text-[11px] text-muted-foreground">
                    {t('settings.consoleLogLimitsHint')}
                  </p>
                </div>
              )}
            </div>
          </div>
        );

      case 'saved-logins':
        return (
          <div className="space-y-3.5">
            <div className="rounded-2xl border border-border/80 bg-card/90 p-4 flex items-center justify-between gap-3">
              <div className="min-w-0">
                <h3 className="text-xs font-semibold uppercase tracking-wide text-muted-foreground flex items-center gap-2">
                  <KeyRound className="h-4 w-4 text-primary" />
                  {t('settings.savedLoginsTitle')}
                </h3>
                <p className="text-xs text-muted-foreground mt-0.5">
                  {t('settings.savedLoginsDesc')}
                </p>
              </div>
              <Button
                size="sm"
                className="rounded-full shrink-0 px-4"
                onClick={() => {
                  resetCredentialForm();
                  setShowCredentialForm(true);
                }}
              >
                <Plus className="h-4 w-4 me-1" />
                {t('settings.addLogin')}
              </Button>
            </div>

            {showCredentialForm && (
              <div className="rounded-2xl border border-primary/30 bg-card/90 p-4 space-y-3">
                <h4 className="text-sm font-semibold">
                  {editingCredential ? t('settings.editLogin') : t('settings.addNewLogin')}
                </h4>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <div className="space-y-1.5">
                    <Label htmlFor="credDomain" className="text-xs">{t('settings.domain')}</Label>
                    <Input
                      id="credDomain"
                      placeholder={t('settings.domainPlaceholder')}
                      value={credentialForm.domain}
                      onChange={(e) => setCredentialForm({ ...credentialForm, domain: e.target.value })}
                      className="h-9 rounded-xl bg-background text-sm"
                    />
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="credProtocol" className="text-xs">{t('settings.protocol')}</Label>
                    <Select
                      value={credentialForm.protocol}
                      onValueChange={(value) => setCredentialForm({ ...credentialForm, protocol: value })}
                    >
                      <SelectTrigger id="credProtocol" className="h-9 rounded-xl bg-background text-sm">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="https">HTTPS</SelectItem>
                        <SelectItem value="http">HTTP</SelectItem>
                        <SelectItem value="ftp">FTP</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                </div>
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                  <div className="space-y-1.5">
                    <Label htmlFor="credUsername" className="text-xs">{t('settings.username')}</Label>
                    <Input
                      id="credUsername"
                      placeholder={t('settings.usernamePlaceholder')}
                      value={credentialForm.username}
                      onChange={(e) => setCredentialForm({ ...credentialForm, username: e.target.value })}
                      className="h-9 rounded-xl bg-background text-sm"
                    />
                  </div>
                  <div className="space-y-1.5">
                    <Label htmlFor="credPassword" className="text-xs">{t('settings.password')}</Label>
                    <div className="relative">
                      <Input
                        id="credPassword"
                        type={showPasswords.has('form') ? 'text' : 'password'}
                        placeholder={t('settings.passwordPlaceholder')}
                        value={credentialForm.password}
                        onChange={(e) => setCredentialForm({ ...credentialForm, password: e.target.value })}
                        className="h-9 rounded-xl bg-background text-sm pe-9"
                      />
                      <button
                        type="button"
                        onClick={() => togglePasswordVisibility('form')}
                        className="absolute end-2.5 top-1/2 -translate-y-1/2 text-muted-foreground hover:text-foreground"
                      >
                        {showPasswords.has('form') ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
                      </button>
                    </div>
                  </div>
                </div>
                <div className="space-y-1.5">
                  <Label htmlFor="credNotes" className="text-xs">{t('settings.notesOptional')}</Label>
                  <Input
                    id="credNotes"
                    placeholder={t('settings.notesPlaceholder')}
                    value={credentialForm.notes}
                    onChange={(e) => setCredentialForm({ ...credentialForm, notes: e.target.value })}
                    className="h-9 rounded-xl bg-background text-sm"
                  />
                </div>
                <div className="flex items-center justify-between pt-1">
                  <div className="flex items-center gap-2">
                    <Switch
                      id="credEnabled"
                      checked={credentialForm.enabled}
                      onCheckedChange={(checked: boolean) => setCredentialForm({ ...credentialForm, enabled: checked })}
                    />
                    <Label htmlFor="credEnabled" className="text-xs cursor-pointer">{t('settings.enabled')}</Label>
                  </div>
                  <div className="flex gap-2">
                    <Button variant="ghost" size="sm" className="rounded-full px-4" onClick={resetCredentialForm}>
                      {t('common.cancel')}
                    </Button>
                    <Button
                      size="sm"
                      className="rounded-full px-4"
                      onClick={handleSaveCredential}
                      disabled={!credentialForm.domain || !credentialForm.username || !credentialForm.password}
                    >
                      {editingCredential ? t('common.update') : t('common.save')}
                    </Button>
                  </div>
                </div>
              </div>
            )}

            <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
              {credentials.length === 0 ? (
                <div className="sm:col-span-2 rounded-2xl border border-dashed border-border p-10 text-center text-muted-foreground">
                  <KeyRound className="h-8 w-8 mx-auto mb-2 opacity-40" />
                  <p className="text-sm font-medium">{t('settings.noLoginsTitle')}</p>
                  <p className="text-xs mt-1">{t('settings.noLoginsHint')}</p>
                </div>
              ) : (
                credentials.map((cred) => (
                  <div
                    key={cred.id}
                    className={`rounded-2xl border border-border/80 p-3.5 flex flex-col justify-between gap-2.5 ${
                      cred.enabled ? 'bg-card/90' : 'bg-muted/40 opacity-65'
                    }`}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 flex-wrap">
                          <span className="text-sm font-semibold truncate">{cred.domain}</span>
                          <span className="text-[10px] text-primary uppercase px-1.5 py-0.5 rounded-md bg-primary/10 font-medium">
                            {cred.protocol}
                          </span>
                          {!cred.enabled && (
                            <span className="text-[10px] text-muted-foreground px-1.5 py-0.5 rounded-md bg-muted">
                              {t('settings.disabled')}
                            </span>
                          )}
                        </div>
                        <div className="flex items-center gap-2 mt-1">
                          <span className="text-xs text-muted-foreground truncate">{cred.username}</span>
                          <span className="text-xs text-muted-foreground">·</span>
                          <span className="text-xs text-muted-foreground font-mono">
                            {showPasswords.has(cred.id) ? cred.password : '••••••••'}
                          </span>
                          <button
                            type="button"
                            onClick={() => togglePasswordVisibility(cred.id)}
                            className="text-muted-foreground hover:text-foreground shrink-0"
                          >
                            {showPasswords.has(cred.id) ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
                          </button>
                        </div>
                      </div>
                      <div className="flex items-center gap-0.5 shrink-0">
                        <Button variant="ghost" size="icon" className="h-7 w-7 rounded-lg" onClick={() => handleEditCredential(cred)}>
                          <Pencil className="h-3.5 w-3.5" />
                        </Button>
                        <Button variant="ghost" size="icon" className="h-7 w-7 rounded-lg text-destructive hover:text-destructive" onClick={() => deleteCredential(cred.id)}>
                          <Trash2 className="h-3.5 w-3.5" />
                        </Button>
                      </div>
                    </div>
                    {(cred.notes || cred.last_used_at) && (
                      <div className="pt-2 border-t border-border/50 flex items-center justify-between gap-2 text-[10px] text-muted-foreground">
                        <span className="truncate">{cred.notes || ''}</span>
                        {cred.last_used_at && (
                          <span className="shrink-0">{t('settings.lastUsed', { date: new Date(cred.last_used_at).toLocaleDateString() })}</span>
                        )}
                      </div>
                    )}
                  </div>
                ))
              )}
            </div>
          </div>
        );

      default:
        return null;
    }
  };

  const tabLabels: Record<SettingsTab, string> = {
    downloads: t('settings.tabs.downloads'),
    categories: t('settings.tabs.categories'),
    notifications: t('settings.tabs.notifications'),
    appearance: t('settings.tabs.appearance'),
    extensions: t('settings.tabs.extensions'),
    proxy: t('settings.tabs.proxy'),
    'saved-logins': t('settings.tabs.savedLogins'),
    advanced: t('settings.tabs.advanced'),
  };

  return (
    <Dialog open={showSettingsDialog} onOpenChange={handleClose}>
      <DialogContent className="sm:max-w-[900px] w-[94vw] h-[640px] max-h-[90vh] flex flex-col p-0 gap-0 bg-background">
        {/* Header + Non-clipping 8-Tab Bar */}
        <div className="border-b border-border/60 bg-card/80 px-5 pt-4 pb-3 space-y-3 flex-shrink-0">
          <DialogHeader className="space-y-0">
            <DialogTitle className="flex items-center gap-3 text-base pe-8">
              <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-primary text-primary-foreground shadow-sm">
                <Settings className="h-4 w-4" />
              </span>
              <span className="flex flex-col text-start">
                <span>{t('settings.title')}</span>
                <DialogDescription className="text-xs font-normal mt-0.5">
                  {t('settings.subtitle')}
                </DialogDescription>
              </span>
            </DialogTitle>
          </DialogHeader>

          <nav className="grid grid-cols-4 sm:flex sm:flex-wrap sm:items-center gap-1 p-1 rounded-2xl bg-muted/60 border border-border/60">
            {tabs.map((tab) => (
              <button
                key={tab.id}
                type="button"
                onClick={() => setActiveTab(tab.id)}
                className={`flex items-center justify-center gap-1.5 rounded-xl px-2.5 py-1.5 text-[11px] font-medium whitespace-nowrap transition-colors border ${
                  activeTab === tab.id
                    ? 'bg-primary text-primary-foreground border-primary shadow-sm'
                    : 'border-transparent hover:bg-card/70 text-muted-foreground hover:text-foreground'
                }`}
              >
                {tab.icon}
                <span>{tabLabels[tab.id]}</span>
              </button>
            ))}
          </nav>
        </div>

        {/* Floating Bento Card Canvas (no single giant DLMan wrapper) */}
        <div className="flex-1 overflow-hidden min-h-0">
          <ScrollArea className="h-full">
            <div className="p-5">{renderTabContent()}</div>
          </ScrollArea>
        </div>

        {/* Split Bottom Action Rail */}
        <DialogFooter className="px-5 py-3 border-t border-border/60 bg-card/80 flex-shrink-0 flex-row items-center justify-between gap-2 sm:space-x-0">
          <div className="flex items-center gap-2 text-xs text-muted-foreground">
            <span
              className={`h-2 w-2 rounded-full ${
                hasChanges ? 'bg-amber-500 animate-pulse' : 'bg-emerald-500/70'
              }`}
            />
            <span>{hasChanges ? 'Unsaved changes' : 'All changes saved'}</span>
          </div>
          <div className="flex items-center gap-2">
            <Button variant="ghost" className="rounded-full px-4" onClick={handleClose}>
              {t('common.cancel')}
            </Button>
            <Button className="rounded-full px-5 font-semibold" onClick={handleSave} disabled={!hasChanges || isSaving}>
              {isSaving ? (
                <>
                  <Loader2 className="me-2 h-4 w-4 animate-spin" />
                  {t('settings.saving')}
                </>
              ) : (
                t('settings.saveChanges')
              )}
            </Button>
          </div>
        </DialogFooter>
      </DialogContent>
      
      {/* Category Edit/Create Dialog */}
      <CategoryDialog
        open={showCategoryDialog}
        onOpenChange={(open) => {
          setShowCategoryDialog(open);
          if (!open) setEditingCategory(null);
        }}
        editCategory={editingCategory}
      />
    </Dialog>
  );
}
