import { ScrollArea } from "@/components/ui/scroll-area";
import { QueueList } from "./QueueList";
import { ActiveDownloads } from "./ActiveDownloads";
import { FolderList } from "./FolderList";
import { NetworkStats } from "./NetworkStats";

export function Sidebar() {
  return (
    <aside className="flex flex-col h-full rounded-2xl border bg-card/85 shadow-sm overflow-hidden min-w-0">
      <ScrollArea
        className="flex-1 min-w-0"
        viewportClassName="[&>div]:!block [&>div]:!min-w-0"
      >
        <div className="p-2.5 space-y-4 min-w-0 overflow-hidden">
          {/* Queues Section */}
          <QueueList />

          {/* Active Downloads Section */}
          <ActiveDownloads />

          {/* Folders Section */}
          <FolderList />
        </div>
      </ScrollArea>

      <NetworkStats />
    </aside>
  );
}
