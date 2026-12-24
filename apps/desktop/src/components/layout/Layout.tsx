import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { PanelGroup, Panel, PanelResizeHandle } from "react-resizable-panels";
import { MenuBar } from "./MenuBar";
import { Sidebar } from "@/components/sidebar/Sidebar";
import { MainContent } from "./MainContent";
import { DevConsole } from "./DevConsole";
import { useSettingsStore } from "@/stores/settings";
import { useUIStore } from "@/stores/ui";
import { cn } from "@/lib/utils";

const isTauri = () =>
  typeof window !== "undefined" &&
  (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !==
    undefined;

export function Layout() {
  const devMode = useSettingsStore((s) => s.settings.dev_mode);
  const { sidebarCollapsed, setSidebarCollapsed, showDevConsole } = useUIStore();
  const [consoleCollapsed, setConsoleCollapsed] = useState(false);
  const [isMaximized, setIsMaximized] = useState(false);

  useEffect(() => {
    document.documentElement.classList.add("window-frameless");
    document.body.classList.add("window-frameless");

    let unlisten: (() => void) | undefined;
    if (isTauri()) {
      const win = getCurrentWindow();
      win.isMaximized().then(setIsMaximized).catch(() => {});
      win
        .onResized(() => {
          win.isMaximized().then(setIsMaximized).catch(() => {});
        })
        .then((fn) => {
          unlisten = fn;
        })
        .catch(() => {});
    }

    return () => {
      document.documentElement.classList.remove("window-frameless");
      document.body.classList.remove("window-frameless");
      unlisten?.();
    };
  }, []);

  return (
    <div
      className={cn(
        "flex flex-col h-screen overflow-hidden bg-background p-2.5 gap-2.5",
        !isMaximized && "border border-border/80"
      )}
    >
      {/* Header Toolbar */}
      <MenuBar isMaximized={isMaximized} onToggleMaximize={() => {
        if (isTauri()) {
          getCurrentWindow().toggleMaximize().catch(() => {});
        }
      }} />

      {/* Main Content Area */}
      <div className="flex-1 overflow-hidden min-h-0">
        <PanelGroup direction="horizontal" className="h-full">
          {/* Sidebar */}
          <Panel
            defaultSize={23}
            minSize={18}
            maxSize={38}
            collapsible
            onCollapse={() => setSidebarCollapsed(true)}
            onExpand={() => setSidebarCollapsed(false)}
            className={cn(
              "transition-opacity duration-200",
              sidebarCollapsed && "hidden"
            )}
          >
            <Sidebar />
          </Panel>

          {/* Resize Handle */}
          <PanelResizeHandle className="w-2.5 flex items-center justify-center group cursor-col-resize">
            <div className="w-0.5 h-10 rounded-full bg-transparent group-hover:bg-primary/60 transition-colors" />
          </PanelResizeHandle>

          {/* Main Content */}
          <Panel defaultSize={77} minSize={50}>
            <PanelGroup direction="vertical" className="h-full">
              <Panel defaultSize={devMode && showDevConsole ? 70 : 100} minSize={30}>
                <MainContent />
              </Panel>

              {/* Dev Console - resizable, collapsible */}
              {devMode && showDevConsole && (
                <>
                  <PanelResizeHandle className="h-2.5 flex items-center justify-center group cursor-row-resize">
                    <div className="h-0.5 w-10 rounded-full bg-muted-foreground/30 group-hover:bg-primary/60 transition-colors" />
                  </PanelResizeHandle>
                  <Panel 
                    defaultSize={30} 
                    minSize={consoleCollapsed ? 3 : 10} 
                    maxSize={consoleCollapsed ? 3 : 60}
                    collapsible
                    className="rounded-2xl border bg-card/90 overflow-hidden"
                  >
                    <DevConsole 
                      isCollapsed={consoleCollapsed} 
                      onToggleCollapse={() => setConsoleCollapsed(!consoleCollapsed)} 
                    />
                  </Panel>
                </>
              )}
            </PanelGroup>
          </Panel>
        </PanelGroup>
      </div>
    </div>
  );
}
