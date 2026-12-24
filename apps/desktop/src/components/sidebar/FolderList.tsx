import { useState, useCallback } from "react";
import { motion, AnimatePresence } from "framer-motion";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "sonner";
import { useTranslation } from "react-i18next";
import {
  AltArrowDownIcon as ChevronDown,
  AltArrowRightIcon as ChevronRight,
  Folder2Icon as Folder,
  FolderOpenIcon as FolderOpen,
  AddIcon as Plus,
  MenuDotsIcon as MoreHorizontal,
  Pen2Icon as Edit,
  PaletteRoundIcon as Palette,
  TrashBinTrashIcon as Trash2,
} from "@solar-icons/react/linear";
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
import { cn } from "@/lib/utils";
import { useCategoryStore, useCategoriesArray, Category } from "@/stores/categories";
import { getCategoryDownloadPath } from "@/lib/download-path";
import { CategoryDialog } from "@/components/dialogs/CategoryDialog";
import { DroppableSidebarItem } from "@/components/dnd/DroppableSidebarItem";
import { getCategoryIcon } from "@/lib/categoryIcons";

// Check if we're in Tauri context
const isTauri = () => typeof window !== 'undefined' && (window as any).__TAURI_INTERNALS__ !== undefined;

export function FolderList() {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(true);
  const [editingCategory, setEditingCategory] = useState<Category | null>(null);
  const [showCategoryDialog, setShowCategoryDialog] = useState(false);
  const categories = useCategoriesArray();
  const { selectedCategoryId, setSelectedCategory, removeCategory } = useCategoryStore();

  const handleAddCategory = useCallback(() => {
    setEditingCategory(null);
    setShowCategoryDialog(true);
  }, []);

  const handleEditCategory = useCallback((category: Category) => {
    setEditingCategory(category);
    setShowCategoryDialog(true);
  }, []);

  const handleDeleteCategory = useCallback((id: string) => {
    removeCategory(id);
  }, [removeCategory]);

  const handleOpenCategoryFolder = useCallback(async (category: Category) => {
    if (!isTauri()) {
      toast.info(t('toasts.openFolderDesktopOnly'));
      return;
    }

    try {
      const folderPath = await getCategoryDownloadPath(category.id);
      await invoke("open_folder", { path: folderPath });
    } catch (err) {
      console.error("Failed to open category folder:", err);
      toast.error(t('toasts.openFolderFailed'));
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
          <Folder className="h-3.5 w-3.5 me-0.5" />
          <span>{t('sidebar.categories')}</span>
          <span className="ms-auto text-[10px] tabular-nums px-1.5 py-0.5 rounded-full bg-muted text-muted-foreground">
            {categories.length}
          </span>
        </button>

        {/* Category Items */}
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
                {/* All Categories option */}
                <div
                  onClick={() => setSelectedCategory(null)}
                  className={cn(
                    "flex items-center gap-2.5 px-2.5 py-2 rounded-xl cursor-pointer transition-colors group border",
                    selectedCategoryId === null
                      ? "bg-primary/10 text-foreground border-primary/25"
                      : "border-transparent hover:bg-accent/70 text-muted-foreground hover:text-foreground"
                  )}
                >
                  <div className="flex items-center justify-center w-6 h-6 rounded-lg bg-muted/80 shrink-0">
                    <Folder className="h-3.5 w-3.5 text-muted-foreground" />
                  </div>
                  <span className="text-xs font-medium truncate flex-1">{t('sidebar.allCategories')}</span>
                </div>

                {categories.map((category) => {
                  const iconConfig = getCategoryIcon(category.icon, category.name);
                  const IconComponent = iconConfig.icon;
                  
                  return (
                    <DroppableSidebarItem key={category.id} id={category.id} type="category">
                      <ContextMenu>
                        <ContextMenuTrigger asChild>
                          <div
                            onClick={() => setSelectedCategory(category.id)}
                            className={cn(
                              "flex items-center gap-2.5 px-2.5 py-2 rounded-xl cursor-pointer transition-colors group border",
                              selectedCategoryId === category.id
                                ? "bg-primary/10 text-foreground border-primary/25"
                                : "border-transparent hover:bg-accent/70 text-muted-foreground hover:text-foreground"
                            )}
                          >
                            <div
                              className="flex items-center justify-center w-6 h-6 rounded-lg shrink-0"
                              style={{ backgroundColor: `${category.color}20` }}
                            >
                              <IconComponent
                                className="h-3.5 w-3.5"
                                style={{ color: category.color }}
                              />
                            </div>
                            <span className="text-xs font-medium truncate flex-1">
                              {category.name}
                            </span>

                            {/* More menu */}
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
                                <DropdownMenuItem onClick={(e) => { e.stopPropagation(); handleOpenCategoryFolder(category); }}>
                                  <FolderOpen className="h-4 w-4 me-2" />
                                  {t('categories.openFolder')}
                                </DropdownMenuItem>
                                <DropdownMenuSeparator />
                                <DropdownMenuItem onClick={(e) => { e.stopPropagation(); handleEditCategory(category); }}>
                                  <Edit className="h-4 w-4 me-2" />
                                  {t('categories.editCategory')}
                                </DropdownMenuItem>
                                <DropdownMenuItem onClick={(e) => { e.stopPropagation(); handleEditCategory(category); }}>
                                  <Palette className="h-4 w-4 me-2" />
                                  {t('categories.changeColor')}
                                </DropdownMenuItem>
                                <DropdownMenuSeparator />
                                <DropdownMenuItem
                                  className="text-destructive focus:text-destructive"
                                  onClick={(e) => { e.stopPropagation(); handleDeleteCategory(category.id); }}
                                >
                                  <Trash2 className="h-4 w-4 me-2" />
                                  {t('categories.deleteCategory')}
                                </DropdownMenuItem>
                              </DropdownMenuContent>
                            </DropdownMenu>
                          </div>
                        </ContextMenuTrigger>
                        <ContextMenuContent className="rounded-xl">
                          <ContextMenuItem onClick={() => handleOpenCategoryFolder(category)}>
                            <FolderOpen className="h-4 w-4 me-2" />
                            {t('categories.openFolder')}
                          </ContextMenuItem>
                          <ContextMenuSeparator />
                          <ContextMenuItem onClick={() => handleEditCategory(category)}>
                            <Edit className="h-4 w-4 me-2" />
                            {t('categories.editCategory')}
                          </ContextMenuItem>
                          <ContextMenuItem onClick={() => handleEditCategory(category)}>
                            <Palette className="h-4 w-4 me-2" />
                            {t('categories.changeColor')}
                          </ContextMenuItem>
                          <ContextMenuSeparator />
                          <ContextMenuItem
                            className="text-destructive focus:text-destructive"
                            onClick={() => handleDeleteCategory(category.id)}
                          >
                            <Trash2 className="h-4 w-4 me-2" />
                            {t('categories.deleteCategory')}
                          </ContextMenuItem>
                        </ContextMenuContent>
                      </ContextMenu>
                    </DroppableSidebarItem>
                  );
                })}


                {/* Add Category Button */}
                <Button
                  variant="ghost"
                  size="sm"
                  className="w-full justify-start h-8 rounded-xl text-xs text-muted-foreground hover:text-foreground hover:bg-accent/60"
                  onClick={handleAddCategory}
                >
                  <Plus className="h-3.5 w-3.5 me-2" />
                  {t('categories.addCategory')}
                </Button>
              </div>
            </motion.div>
          )}
        </AnimatePresence>
      </div>

      {/* Category Dialog */}
      <CategoryDialog
        open={showCategoryDialog}
        onOpenChange={setShowCategoryDialog}
        editCategory={editingCategory}
      />
    </>
  );
}
