import {
  RoundedMagnifierIcon as Search,
  SortVerticalIcon as ArrowUpDown,
  SortFromBottomToTopIcon as SortAsc,
  SortFromTopToBottomIcon as SortDesc,
  PulseIcon as Activity,
  ChecklistMinimalisticIcon as ListTodo,
  Folder2Icon as Folder,
  CloseIcon as X,
} from "@solar-icons/react/linear";
import { useTranslation } from "react-i18next";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  useDownloadStore,
  type DownloadFilter,
  type SortField,
} from "@/stores/downloads";
import { useQueueStore, useQueuesArray } from "@/stores/queues";
import { useCategoryStore, useCategoriesArray } from "@/stores/categories";
import { getCategoryIcon } from "@/lib/categoryIcons";
import { cn } from "@/lib/utils";

export function FilterBar() {
  const { t } = useTranslation();

  // Status filter options with colors
  const FILTERS: { value: DownloadFilter; label: string; color: string }[] = [
    { value: "all", label: t('filters.all'), color: "text-foreground" },
    { value: "active", label: t('filters.active'), color: "text-blue-500" },
    { value: "completed", label: t('filters.completed'), color: "text-green-500" },
    { value: "paused", label: t('filters.paused'), color: "text-amber-500" },
    { value: "queued", label: t('filters.queued'), color: "text-slate-500" },
    { value: "failed", label: t('filters.failed'), color: "text-red-500" },
  ];

  const SORT_OPTIONS: { value: SortField; label: string }[] = [
    { value: "date", label: t('sort.date') },
    { value: "name", label: t('sort.name') },
    { value: "size", label: t('sort.size') },
    { value: "progress", label: t('sort.progress') },
    { value: "status", label: t('sort.status') },
  ];

  const {
    filter, 
    searchQuery, 
    sortBy, 
    sortOrder, 
    setFilter, 
    setSearchQuery, 
    setSortBy, 
    setSortOrder,
  } = useDownloadStore();

  const queues = useQueuesArray();
  const selectedQueueId = useQueueStore((s) => s.selectedQueueId);
  const setSelectedQueue = useQueueStore((s) => s.setSelectedQueue);

  const categories = useCategoriesArray();
  const selectedCategoryId = useCategoryStore((s) => s.selectedCategoryId);
  const setSelectedCategory = useCategoryStore((s) => s.setSelectedCategory);

  const toggleSortOrder = () => {
    setSortOrder(sortOrder === "asc" ? "desc" : "asc");
  };

  // Get current filter config
  const currentFilter = FILTERS.find(f => f.value === filter) || FILTERS[0];
  const selectedQueue = selectedQueueId ? queues.find(q => q.id === selectedQueueId) : null;
  const selectedCategory = selectedCategoryId ? categories.find(c => c.id === selectedCategoryId) : null;

  // Check if any filters are active (not at default values)
  const hasActiveFilters = filter !== "all" || selectedQueueId !== null || selectedCategoryId !== null || searchQuery !== "";

  const clearAllFilters = () => {
    setFilter("all");
    setSelectedQueue(null);
    setSelectedCategory(null);
    setSearchQuery("");
  };

  return (
    <div className="flex items-center gap-2 px-3.5 py-2.5 border-b border-border/60 bg-card/60">
      {/* Filter Selects Group */}
      <div className="flex items-center gap-1.5 flex-shrink-0">
        {/* Status Filter */}
        <Select value={filter} onValueChange={(v) => setFilter(v as DownloadFilter)}>
          <SelectTrigger
            className={cn(
              "h-8 w-auto min-w-[76px] text-xs px-3 gap-1.5 rounded-full bg-background/70 border-border/70",
              currentFilter.color !== "text-foreground" && currentFilter.color
            )}
          >
            {filter === "all" && <Activity className="h-3.5 w-3.5 flex-shrink-0 text-muted-foreground" />}
            <SelectValue />
          </SelectTrigger>
          <SelectContent className="rounded-xl">
            {FILTERS.map(({ value, label, color }) => (
              <SelectItem key={value} value={value} className="text-xs rounded-lg">
                <span className={color}>{label}</span>
              </SelectItem>
            ))}
          </SelectContent>
        </Select>

        {/* Queue Filter */}
        <Select 
          value={selectedQueueId ?? "all"} 
          onValueChange={(v) => setSelectedQueue(v === "all" ? null : v)}
        >
          <SelectTrigger 
            className="h-8 w-auto min-w-[88px] text-xs px-3 gap-1.5 rounded-full bg-background/70 border-border/70"
            style={selectedQueue ? { color: selectedQueue.color } : undefined}
          >
            {!selectedQueue && <ListTodo className="h-3.5 w-3.5 flex-shrink-0 text-muted-foreground" />}
            <SelectValue />
          </SelectTrigger>
          <SelectContent className="rounded-xl">
            <SelectItem value="all" className="text-xs rounded-lg">
              {t('filterBar.allQueues')}
            </SelectItem>
            {queues.map((queue) => (
              <SelectItem key={queue.id} value={queue.id} className="text-xs rounded-lg">
                <span style={{ color: queue.color }}>{queue.name}</span>
              </SelectItem>
            ))}
          </SelectContent>
        </Select>

        {/* Category Filter */}
        <Select 
          value={selectedCategoryId ?? "all"} 
          onValueChange={(v) => setSelectedCategory(v === "all" ? null : v)}
        >
          <SelectTrigger 
            className="h-8 w-auto min-w-[88px] text-xs px-3 gap-1.5 rounded-full bg-background/70 border-border/70"
            style={selectedCategory ? { color: selectedCategory.color } : undefined}
          >
            {!selectedCategory && <Folder className="h-3.5 w-3.5 flex-shrink-0 text-muted-foreground" />}
            <SelectValue />
          </SelectTrigger>
          <SelectContent className="rounded-xl">
            <SelectItem value="all" className="text-xs rounded-lg">
              {t('sidebar.allCategories')}
            </SelectItem>
            {categories.map((category) => {
              const iconConfig = getCategoryIcon(category.icon, category.name);
              const IconComponent = iconConfig.icon;
              return (
                <SelectItem key={category.id} value={category.id} className="text-xs rounded-lg">
                  <div className="flex items-center gap-1.5">
                    <IconComponent 
                      className="h-3 w-3 flex-shrink-0" 
                      style={{ color: category.color }}
                    />
                    <span style={{ color: category.color }}>{category.name}</span>
                  </div>
                </SelectItem>
              );
            })}
          </SelectContent>
        </Select>

        {/* Clear All Filters */}
        {hasActiveFilters && (
          <Button
            variant="ghost"
            size="sm"
            className="h-8 px-2.5 rounded-full text-xs text-muted-foreground hover:text-foreground gap-1"
            onClick={clearAllFilters}
          >
            <X className="h-3 w-3" />
            {t('common.clear')}
          </Button>
        )}
      </div>

      {/* Spacer */}
      <div className="flex-1 min-w-0" />

      {/* Sort Options */}
      <div className="flex items-center gap-1 flex-shrink-0">
        <Select value={sortBy} onValueChange={(v) => setSortBy(v as SortField)}>
          <SelectTrigger className="h-8 w-auto min-w-[74px] text-xs px-3 gap-1.5 rounded-full bg-background/70 border-border/70">
            <ArrowUpDown className="h-3 w-3 flex-shrink-0 text-muted-foreground" />
            <SelectValue />
          </SelectTrigger>
          <SelectContent className="rounded-xl">
            {SORT_OPTIONS.map(({ value, label }) => (
              <SelectItem key={value} value={value} className="text-xs rounded-lg">
                {label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button
          variant="ghost"
          size="icon"
          className="h-8 w-8 rounded-full bg-background/50 border border-border/60"
          onClick={toggleSortOrder}
          title={sortOrder === "asc" ? t('sort.ascending') : t('sort.descending')}
        >
          {sortOrder === "asc" ? (
            <SortAsc className="h-3.5 w-3.5" />
          ) : (
            <SortDesc className="h-3.5 w-3.5" />
          )}
        </Button>
      </div>

      {/* Search */}
      <div className="relative w-32 sm:w-44 flex-shrink-0">
        <Search className="absolute start-3 top-1/2 -translate-y-1/2 h-3.5 w-3.5 text-muted-foreground pointer-events-none" />
        <Input
          placeholder={t('common.searchPlaceholder')}
          value={searchQuery}
          onChange={(e) => setSearchQuery(e.target.value)}
          className="ps-8 pe-3 h-8 text-xs rounded-full bg-background/70 border-border/70"
        />
      </div>
    </div>
  );
}
