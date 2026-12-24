import { useState, useCallback } from "react";
import { motion, AnimatePresence } from "framer-motion";
import {
  AltArrowDownIcon as ChevronDown,
  AltArrowRightIcon as ChevronRight,
  AddIcon as Plus,
  ChecklistMinimalisticIcon as ListTodo,
  MenuDotsIcon as MoreHorizontal,
  Pen2Icon as Edit,
  PaletteRoundIcon as Palette,
  TrashBinTrashIcon as Trash2,
  PlayIcon as Play,
  PauseIcon as Pause,
  ClockCircleIcon as Clock,
} from "@solar-icons/react/linear";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from "@/components/ui/context-menu";
import { useQueueStore, useQueuesArray, DEFAULT_QUEUE_ID } from "@/stores/queues";
import { cn } from "@/lib/utils";
import { QueueDialog } from "@/components/dialogs/QueueDialog";
import { DroppableSidebarItem } from "@/components/dnd/DroppableSidebarItem";
import { useQueueSchedules, formatTimeUntil } from "@/hooks/useQueueSchedules";
import type { Queue } from "@/types";

export function QueueList() {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(true);
  const [editingQueue, setEditingQueue] = useState<Queue | null>(null);
  const [showQueueDialog, setShowQueueDialog] = useState(false);
  const queues = useQueuesArray();
  const { selectedQueueId, setSelectedQueue, removeQueue } = useQueueStore();
  const { schedules } = useQueueSchedules();

  const handleAddQueue = useCallback(() => {
    setEditingQueue(null);
    setShowQueueDialog(true);
  }, []);

  const handleEditQueue = useCallback((queue: Queue) => {
    setEditingQueue(queue);
    setShowQueueDialog(true);
  }, []);

  const handleDeleteQueue = useCallback((queue: Queue) => {
    if (queue.id !== DEFAULT_QUEUE_ID) {
      removeQueue(queue.id);
    }
  }, [removeQueue]);

  const handleStartQueue = useCallback(async (queue: Queue) => {
    try {
      await invoke('start_queue', { id: queue.id });
      toast.success(t('toasts.queueStarted', { name: queue.name }));
    } catch (error) {
      console.error('Failed to start queue:', error);
      toast.error(t('toasts.queueStartFailed'));
    }
  }, [t]);

  const handlePauseQueue = useCallback(async (queue: Queue) => {
    try {
      await invoke('stop_queue', { id: queue.id });
      toast.success(t('toasts.queueStopped', { name: queue.name }));
    } catch (error) {
      console.error('Failed to stop queue:', error);
      toast.error(t('toasts.queueStopFailed'));
    }
  }, [t]);

  return (
    <>
      <div>
        {/* Header */}
        <button
          onClick={() => setExpanded(!expanded)}
          className="flex items-center gap-1.5 w-full px-2.5 py-1.5 rounded-xl text-xs font-medium text-muted-foreground hover:text-foreground hover:bg-muted/40 transition-colors"
        >
          {expanded ? (
            <ChevronDown className="h-3.5 w-3.5" />
          ) : (
            <ChevronRight className="h-3.5 w-3.5 rtl:rotate-180" />
          )}
          <ListTodo className="h-3.5 w-3.5 me-0.5" />
          <span>{t('sidebar.queues')}</span>
          <span className="ms-auto text-[10px] tabular-nums px-1.5 py-0.5 rounded-full bg-muted text-muted-foreground">
            {queues.length}
          </span>
        </button>

        {/* Queue Items */}
        <AnimatePresence initial={false}>
          {expanded && (
            <motion.div
              initial={{ height: 0, opacity: 0 }}
              animate={{ height: "auto", opacity: 1 }}
              exit={{ height: 0, opacity: 0 }}
              transition={{ duration: 0.2 }}
              className="overflow-hidden"
            >
              <div className="mt-1.5 space-y-1">
                {/* All Downloads */}
                <div
                  onClick={() => setSelectedQueue(null)}
                  className={cn(
                    "relative flex items-center gap-2.5 px-2.5 py-2 rounded-xl cursor-pointer transition-colors group border",
                    selectedQueueId === null
                      ? "bg-primary/10 text-foreground border-primary/25"
                      : "border-transparent hover:bg-accent/70 text-muted-foreground hover:text-foreground"
                  )}
                >
                  <div
                    className="w-2.5 h-2.5 rounded-full shrink-0"
                    style={{ backgroundColor: selectedQueueId === null ? "hsl(var(--primary))" : "#6b7280" }}
                  />
                  <span className="text-xs font-medium truncate flex-1">{t('sidebar.allDownloads')}</span>
                </div>

                {/* Individual Queues */}
                {queues.map((queue) => (
                  <DroppableSidebarItem key={queue.id} id={queue.id} type="queue">
                    <QueueItem
                      queue={queue}
                      isSelected={selectedQueueId === queue.id}
                      isDefault={queue.id === DEFAULT_QUEUE_ID}
                      secondsUntilStart={schedules.get(queue.id)}
                      onClick={() => setSelectedQueue(queue.id)}
                      onEdit={() => handleEditQueue(queue)}
                      onDelete={() => handleDeleteQueue(queue)}
                      onStart={() => handleStartQueue(queue)}
                      onPause={() => handlePauseQueue(queue)}
                    />
                  </DroppableSidebarItem>
                ))}

                {/* Add Queue Button */}
                <Button
                  variant="ghost"
                  size="sm"
                  className="w-full justify-start h-8 rounded-xl text-xs text-muted-foreground hover:text-foreground hover:bg-accent/60"
                  onClick={handleAddQueue}
                >
                  <Plus className="h-3.5 w-3.5 me-2" />
                  {t('queues.addQueue')}
                </Button>
              </div>
            </motion.div>
          )}
        </AnimatePresence>
      </div>

      {/* Queue Dialog */}
      <QueueDialog
        open={showQueueDialog}
        onOpenChange={setShowQueueDialog}
        editQueue={editingQueue}
      />
    </>
  );
}

interface QueueItemProps {
  queue: Queue;
  isSelected?: boolean;
  isDefault?: boolean;
  secondsUntilStart?: number | null;
  onClick?: () => void;
  onEdit?: () => void;
  onDelete?: () => void;
  onStart?: () => void;
  onPause?: () => void;
}

function QueueItem({
  queue,
  isSelected,
  isDefault,
  secondsUntilStart,
  onClick,
  onEdit,
  onDelete,
  onStart,
  onPause,
}: QueueItemProps) {
  const { t } = useTranslation();
  const timeUntil = formatTimeUntil(secondsUntilStart);

  const renderMenuItems = (isDropdown: boolean) => {
    const MenuItem = isDropdown ? DropdownMenuItem : ContextMenuItem;
    const MenuSeparator = isDropdown ? DropdownMenuSeparator : ContextMenuSeparator;

    return (
      <>
        <MenuItem onClick={(e) => { e.stopPropagation(); onStart?.(); }}>
          <Play className="h-4 w-4 mr-2" />
          {t('queues.startAll')}
        </MenuItem>
        <MenuItem onClick={(e) => { e.stopPropagation(); onPause?.(); }}>
          <Pause className="h-4 w-4 mr-2" />
          {t('queues.pauseAll')}
        </MenuItem>
        <MenuSeparator />
        <MenuItem onClick={(e) => { e.stopPropagation(); onEdit?.(); }}>
          <Edit className="h-4 w-4 mr-2" />
          {t('queues.editQueue')}
        </MenuItem>
        <MenuItem onClick={(e) => { e.stopPropagation(); onEdit?.(); }}>
          <Palette className="h-4 w-4 mr-2" />
          {t('queues.changeColor')}
        </MenuItem>
        {!isDefault && (
          <>
            <MenuSeparator />
            <MenuItem
              className="text-destructive focus:text-destructive"
              onClick={(e) => { e.stopPropagation(); onDelete?.(); }}
            >
              <Trash2 className="h-4 w-4 mr-2" />
              {t('queues.deleteQueue')}
            </MenuItem>
          </>
        )}
      </>
    );
  };

  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <div
          onClick={onClick}
          className={cn(
            "relative flex items-center gap-2.5 px-2.5 py-2 rounded-xl cursor-pointer transition-colors group border",
            isSelected
              ? "bg-primary/10 text-foreground border-primary/25"
              : "border-transparent hover:bg-accent/70 text-muted-foreground hover:text-foreground",
          )}
        >
          {/* Color indicator or icon */}
          {queue.icon ? (
            <span className="text-sm shrink-0">{queue.icon}</span>
          ) : (
            <div
              className="w-2.5 h-2.5 rounded-full shrink-0"
              style={{ backgroundColor: queue.color }}
            />
          )}

          {/* Name */}
          <span className="text-xs font-medium truncate flex-1">{queue.name}</span>

          {/* Scheduled start countdown */}
          {timeUntil && (
            <span className="flex items-center gap-1 text-[10px] tabular-nums text-muted-foreground bg-muted/70 px-1.5 py-0.5 rounded-full" title={t('queues.timeUntilStart')}>
              <Clock className="h-3 w-3" />
              {timeUntil}
            </span>
          )}

          {/* More menu (not for default queue) */}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                variant="ghost"
                size="icon"
                className="h-6 w-6 rounded-full opacity-0 group-hover:opacity-100 transition-opacity"
                onClick={(e) => e.stopPropagation()}
              >
                <MoreHorizontal className="h-3.5 w-3.5" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="rounded-xl">
              {renderMenuItems(true)}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </ContextMenuTrigger>
      <ContextMenuContent>
        {renderMenuItems(false)}
      </ContextMenuContent>
    </ContextMenu>
  );
}
