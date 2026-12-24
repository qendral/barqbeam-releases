import { useEffect, useState } from 'react';
import { settingsStorage } from '@/lib/storage';
import type { ExtensionSettings } from '@/types';
import { DEFAULT_EXTENSION_SETTINGS } from '@/types';
import {
  SettingsMinimalisticIcon as Settings,
  GlobalIcon as Globe,
  BoltIcon as Zap,
  DisketteIcon as Save,
  RestartIcon as RotateCcw,
  CheckCircleIcon as CheckCircle,
  CloseIcon as X,
  AddIcon as Plus,
  FileIcon as FileType,
} from '@solar-icons/react/linear';

export default function App() {
  const [settings, setSettings] = useState<ExtensionSettings | null>(null);
  const [saved, setSaved] = useState(false);
  const [newSite, setNewSite] = useState('');
  const [newPattern, setNewPattern] = useState('');

  useEffect(() => {
    settingsStorage.get().then(setSettings);
  }, []);

  // Detect theme
  const isDark =
    settings?.theme === 'dark' ||
    (settings?.theme === 'system' &&
      window.matchMedia('(prefers-color-scheme: dark)').matches);

  const handleSave = async () => {
    if (settings) {
      await settingsStorage.set(settings);
      setSaved(true);
      setTimeout(() => setSaved(false), 2000);
    }
  };

  const handleReset = () => {
    setSettings({ ...DEFAULT_EXTENSION_SETTINGS });
  };

  const updateSetting = <K extends keyof ExtensionSettings>(
    key: K,
    value: ExtensionSettings[K]
  ) => {
    if (settings) {
      setSettings({ ...settings, [key]: value });
    }
  };

  const addDisabledSite = () => {
    if (newSite.trim() && settings) {
      if (!settings.disabledSites.includes(newSite.trim())) {
        setSettings({
          ...settings,
          disabledSites: [...settings.disabledSites, newSite.trim()],
        });
      }
      setNewSite('');
    }
  };

  const removeDisabledSite = (site: string) => {
    if (settings) {
      setSettings({
        ...settings,
        disabledSites: settings.disabledSites.filter((s) => s !== site),
      });
    }
  };

  const addPattern = () => {
    if (newPattern.trim() && settings) {
      // Ensure it starts with a dot
      let pattern = newPattern.trim().toLowerCase();
      if (!pattern.startsWith('.') && !pattern.startsWith('*')) {
        pattern = '.' + pattern;
      }
      if (!settings.interceptPatterns.includes(pattern)) {
        setSettings({
          ...settings,
          interceptPatterns: [...settings.interceptPatterns, pattern],
        });
      }
      setNewPattern('');
    }
  };

  const removePattern = (pattern: string) => {
    if (settings) {
      setSettings({
        ...settings,
        interceptPatterns: settings.interceptPatterns.filter((p) => p !== pattern),
      });
    }
  };

  const resetPatterns = () => {
    if (settings) {
      setSettings({
        ...settings,
        interceptPatterns: DEFAULT_EXTENSION_SETTINGS.interceptPatterns,
      });
    }
  };

  if (!settings) {
    return (
      <div className="min-h-screen flex items-center justify-center">
        <div className="animate-spin h-8 w-8 border-4 border-primary border-t-transparent rounded-full" />
      </div>
    );
  }

  return (
    <div className={`${isDark ? 'dark' : ''}`}>
      <div className="min-h-screen bg-background text-foreground">
        <div className="w-full max-w-4xl mx-auto py-8 px-6">
          {/* Header */}
          <div className="flex items-center gap-3.5 mb-7 p-4 rounded-2xl border bg-card shadow-sm">
            <img
              src="/icon/128.png"
              alt="BarqBeam"
              className="w-12 h-12 rounded-2xl object-cover ring-1 ring-primary/25 shrink-0"
            />
            <div>
              <h1 className="text-xl font-semibold tracking-tight">BarqBeam Extension Settings</h1>
              <p className="text-sm text-muted-foreground">
                Configure browser interception, native auto-wake, and playlist capture
              </p>
            </div>
          </div>

          {/* Save notification */}
          {saved && (
            <div className="mb-6 flex items-center gap-2 text-emerald-600 dark:text-emerald-400 bg-emerald-500/10 border border-emerald-500/25 px-4 py-2.5 rounded-2xl">
              <CheckCircle className="w-4 h-4 shrink-0" />
              <span className="text-sm font-medium">Settings saved</span>
            </div>
          )}

          {/* General Settings */}
          <section className="mb-6">
            <h2 className="flex items-center gap-2 text-sm font-semibold text-muted-foreground px-1 mb-2.5">
              <Settings className="w-4 h-4" />
              General
            </h2>

            <div className="space-y-4 bg-card border rounded-2xl p-5 shadow-sm">
              {/* Enabled */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Enable Extension</p>
                  <p className="text-sm text-muted-foreground">
                    Turn the extension on or off
                  </p>
                </div>
                <label className="relative inline-flex items-center cursor-pointer">
                  <input
                    type="checkbox"
                    checked={settings.enabled}
                    onChange={(e) => updateSetting('enabled', e.target.checked)}
                    className="sr-only peer"
                  />
                  <div className="w-11 h-6 bg-muted rounded-full peer peer-checked:bg-primary peer-focus:ring-2 peer-focus:ring-primary/50 after:content-[''] after:absolute after:top-0.5 after:left-[2px] after:bg-white after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:after:translate-x-full"></div>
                </label>
              </div>

              {/* Auto Intercept */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Auto-Intercept Downloads</p>
                  <p className="text-sm text-muted-foreground">
                    Automatically capture downloads matching file patterns
                  </p>
                </div>
                <label className="relative inline-flex items-center cursor-pointer">
                  <input
                    type="checkbox"
                    checked={settings.autoIntercept}
                    onChange={(e) =>
                      updateSetting('autoIntercept', e.target.checked)
                    }
                    className="sr-only peer"
                  />
                  <div className="w-11 h-6 bg-muted rounded-full peer peer-checked:bg-primary after:content-[''] after:absolute after:top-0.5 after:left-[2px] after:bg-white after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:after:translate-x-full"></div>
                </label>
              </div>

              {/* Port */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Connection Port</p>
                  <p className="text-sm text-muted-foreground">
                    Port for connecting to BarqBeam desktop app
                  </p>
                </div>
                <input
                  type="number"
                  value={settings.port}
                  onChange={(e) =>
                    updateSetting('port', parseInt(e.target.value) || 7899)
                  }
                  className="w-24 px-3 py-1.5 text-sm bg-background border rounded-xl focus:outline-none focus:ring-2 focus:ring-primary/50"
                />
              </div>

              {/* Theme */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Theme</p>
                  <p className="text-sm text-muted-foreground">
                    Extension color scheme
                  </p>
                </div>
                <select
                  value={settings.theme}
                  onChange={(e) =>
                    updateSetting('theme', e.target.value as ExtensionSettings['theme'])
                  }
                  className="px-3 py-1.5 text-sm bg-background border rounded-xl focus:outline-none focus:ring-2 focus:ring-primary/50"
                >
                  <option value="system">System</option>
                  <option value="light">Light</option>
                  <option value="dark">Dark</option>
                </select>
              </div>
            </div>
          </section>

          {/* Behavior Settings */}
          <section className="mb-6">
            <h2 className="flex items-center gap-2 text-sm font-semibold text-muted-foreground px-1 mb-2.5">
              <Zap className="w-4 h-4" />
              Behavior
            </h2>

            <div className="space-y-4 bg-card border rounded-2xl p-5 shadow-sm">
              {/* Fallback to Browser */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Fallback to Browser</p>
                  <p className="text-sm text-muted-foreground">
                    Use browser downloads when BarqBeam cannot wake
                  </p>
                </div>
                <label className="relative inline-flex items-center cursor-pointer">
                  <input
                    type="checkbox"
                    checked={settings.fallbackToBrowser}
                    onChange={(e) =>
                      updateSetting('fallbackToBrowser', e.target.checked)
                    }
                    className="sr-only peer"
                  />
                  <div className="w-11 h-6 bg-muted rounded-full peer peer-checked:bg-primary after:content-[''] after:absolute after:top-0.5 after:left-[2px] after:bg-white after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:after:translate-x-full"></div>
                </label>
              </div>

              {/* Content-Disposition Attachment Intercept */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Intercept Server Attachments</p>
                  <p className="text-sm text-muted-foreground">
                    Capture any URL returning Content-Disposition: attachment regardless of extension
                  </p>
                </div>
                <label className="relative inline-flex items-center cursor-pointer">
                  <input
                    type="checkbox"
                    checked={settings.interceptOnContentDisposition}
                    onChange={(e) =>
                      updateSetting('interceptOnContentDisposition', e.target.checked)
                    }
                    className="sr-only peer"
                  />
                  <div className="w-11 h-6 bg-muted rounded-full peer peer-checked:bg-primary after:content-[''] after:absolute after:top-0.5 after:left-[2px] after:bg-white after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:after:translate-x-full"></div>
                </label>
              </div>

              {/* Skip Form POST */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Skip Form POST Responses</p>
                  <p className="text-sm text-muted-foreground">
                    Ignore non-attachment HTTP POST responses (hold Alt+Click anytime to bypass)
                  </p>
                </div>
                <label className="relative inline-flex items-center cursor-pointer">
                  <input
                    type="checkbox"
                    checked={settings.skipPostDownloads}
                    onChange={(e) =>
                      updateSetting('skipPostDownloads', e.target.checked)
                    }
                    className="sr-only peer"
                  />
                  <div className="w-11 h-6 bg-muted rounded-full peer peer-checked:bg-primary after:content-[''] after:absolute after:top-0.5 after:left-[2px] after:bg-white after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:after:translate-x-full"></div>
                </label>
              </div>

              {/* Auto Wake Native Host */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Auto-Wake BarqBeam Desktop</p>
                  <p className="text-sm text-muted-foreground">
                    Automatically start BarqBeam into Tray Mode when a download begins
                  </p>
                </div>
                <label className="relative inline-flex items-center cursor-pointer">
                  <input
                    type="checkbox"
                    checked={settings.autoWakeApp}
                    onChange={(e) =>
                      updateSetting('autoWakeApp', e.target.checked)
                    }
                    className="sr-only peer"
                  />
                  <div className="w-11 h-6 bg-muted rounded-full peer peer-checked:bg-primary after:content-[''] after:absolute after:top-0.5 after:left-[2px] after:bg-white after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:after:translate-x-full"></div>
                </label>
              </div>

              {/* Minimum Size KB */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Minimum File Size (KB)</p>
                  <p className="text-sm text-muted-foreground">
                    Skip files smaller than this threshold when size is known (0 = intercept all)
                  </p>
                </div>
                <input
                  type="number"
                  min={0}
                  value={settings.minInterceptSizeKb}
                  onChange={(e) =>
                    updateSetting('minInterceptSizeKb', Math.max(0, parseInt(e.target.value, 10) || 0))
                  }
                  className="w-24 px-3 py-1.5 text-sm bg-background border rounded-xl focus:outline-none focus:ring-2 focus:ring-primary/50"
                />
              </div>

              {/* Notifications */}
              <div className="flex items-center justify-between">
                <div>
                  <p className="font-medium">Show Notifications</p>
                  <p className="text-sm text-muted-foreground">
                    Display notifications for downloads
                  </p>
                </div>
                <label className="relative inline-flex items-center cursor-pointer">
                  <input
                    type="checkbox"
                    checked={settings.showNotifications}
                    onChange={(e) =>
                      updateSetting('showNotifications', e.target.checked)
                    }
                    className="sr-only peer"
                  />
                  <div className="w-11 h-6 bg-muted rounded-full peer peer-checked:bg-primary after:content-[''] after:absolute after:top-0.5 after:left-[2px] after:bg-white after:rounded-full after:h-5 after:w-5 after:transition-all peer-checked:after:translate-x-full"></div>
                </label>
              </div>
            </div>
          </section>

          {/* Disabled Sites */}
          <section className="mb-6">
            <h2 className="flex items-center gap-2 text-sm font-semibold text-muted-foreground px-1 mb-2.5">
              <Globe className="w-4 h-4" />
              Disabled Sites
            </h2>

            <div className="bg-card border rounded-2xl p-5 shadow-sm">
              <p className="text-sm text-muted-foreground mb-4">
                BarqBeam will not intercept downloads from these sites. Use wildcards
                like *.example.com to match subdomains.
              </p>

              <div className="flex gap-2 mb-4">
                <input
                  type="text"
                  value={newSite}
                  onChange={(e) => setNewSite(e.target.value)}
                  onKeyDown={(e) => e.key === 'Enter' && addDisabledSite()}
                  placeholder="Enter hostname (e.g., example.com)"
                  className="flex-1 px-3.5 py-2 text-sm bg-background border rounded-xl focus:outline-none focus:ring-2 focus:ring-primary/50"
                />
                <button
                  onClick={addDisabledSite}
                  className="px-4 py-2 bg-primary text-primary-foreground rounded-full hover:bg-primary/90 transition-colors"
                >
                  <Plus className="w-4 h-4" />
                </button>
              </div>

              {settings.disabledSites.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  No sites disabled
                </p>
              ) : (
                <div className="space-y-2">
                  {settings.disabledSites.map((site) => (
                    <div
                      key={site}
                      className="flex items-center justify-between bg-muted/50 px-3.5 py-2 rounded-xl"
                    >
                      <span className="text-sm">{site}</span>
                      <button
                        onClick={() => removeDisabledSite(site)}
                        className="p-1 hover:bg-destructive/20 rounded-full transition-colors text-muted-foreground hover:text-destructive"
                      >
                        <X className="w-4 h-4" />
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </section>

          {/* File Patterns */}
          <section className="mb-6">
            <h2 className="flex items-center gap-2 text-sm font-semibold text-muted-foreground px-1 mb-2.5">
              <FileType className="w-4 h-4" />
              File Patterns
            </h2>

            <div className="bg-card border rounded-2xl p-5 shadow-sm">
              <p className="text-sm text-muted-foreground mb-4">
                File extensions that will be intercepted when auto-intercept is
                enabled. Add extensions like <code className="px-1.5 py-0.5 bg-muted rounded-md">.pdf</code> or patterns like <code className="px-1.5 py-0.5 bg-muted rounded-md">*.zip</code>.
              </p>

              <div className="flex gap-2 mb-4">
                <input
                  type="text"
                  value={newPattern}
                  onChange={(e) => setNewPattern(e.target.value)}
                  onKeyDown={(e) => e.key === 'Enter' && addPattern()}
                  placeholder="Enter extension (e.g., .pdf, .zip)"
                  className="flex-1 px-3.5 py-2 text-sm bg-background border rounded-xl focus:outline-none focus:ring-2 focus:ring-primary/50"
                />
                <button
                  onClick={addPattern}
                  className="px-4 py-2 bg-primary text-primary-foreground rounded-full hover:bg-primary/90 transition-colors"
                  title="Add pattern"
                >
                  <Plus className="w-4 h-4" />
                </button>
                <button
                  onClick={resetPatterns}
                  className="px-4 py-2 bg-secondary text-secondary-foreground rounded-full hover:bg-secondary/80 transition-colors text-sm"
                  title="Reset to defaults"
                >
                  <RotateCcw className="w-4 h-4" />
                </button>
              </div>

              <div className="flex flex-wrap gap-2">
                {settings.interceptPatterns.map((pattern) => (
                  <span
                    key={pattern}
                    className="group flex items-center gap-1 px-3 py-1 bg-muted text-xs font-medium rounded-full hover:bg-muted/80 transition-colors"
                  >
                    {pattern}
                    <button
                      onClick={() => removePattern(pattern)}
                      className="ms-0.5 p-0.5 rounded-full hover:bg-destructive/20 hover:text-destructive transition-colors opacity-60 group-hover:opacity-100"
                      title={`Remove ${pattern}`}
                    >
                      <X className="w-3 h-3" />
                    </button>
                  </span>
                ))}
              </div>

              {settings.interceptPatterns.length === 0 && (
                <p className="text-sm text-muted-foreground mt-2">
                  No patterns defined - all downloads will be intercepted
                </p>
              )}
            </div>
          </section>

          {/* Actions */}
          <div className="flex items-center gap-3">
            <button
              onClick={handleSave}
              className="flex items-center gap-2 px-5 py-2.5 bg-primary text-primary-foreground rounded-full hover:bg-primary/90 transition-colors font-medium text-sm"
            >
              <Save className="w-4 h-4" />
              Save Settings
            </button>
            <button
              onClick={handleReset}
              className="flex items-center gap-2 px-5 py-2.5 bg-secondary text-secondary-foreground rounded-full hover:bg-secondary/80 transition-colors font-medium text-sm"
            >
              <RotateCcw className="w-4 h-4" />
              Reset to Defaults
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
