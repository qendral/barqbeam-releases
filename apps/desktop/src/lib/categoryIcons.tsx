// Category icons mapping - using Solar Icons (480 Design, CC BY 4.0)
import type { ComponentProps, ComponentType } from 'react';
import {
  MusicNoteIcon,
  ClapperboardPlayIcon,
  DocumentTextIcon,
  GalleryIcon,
  ArchiveMinimalisticIcon,
  BoxIcon,
  Folder2Icon,
  ProgrammingIcon,
  DatabaseIcon,
  GamepadIcon,
} from '@solar-icons/react/linear';

export type CategoryIconComponent = ComponentType<ComponentProps<typeof Folder2Icon>>;

export interface CategoryIconConfig {
  icon: CategoryIconComponent;
  color: string;
  bgColor: string;
}

// Map category IDs to their icon configurations
export const CATEGORY_ICONS: Record<string, CategoryIconConfig> = {
  music: {
    icon: MusicNoteIcon,
    color: 'text-green-500',
    bgColor: 'bg-green-500/10',
  },
  videos: {
    icon: ClapperboardPlayIcon,
    color: 'text-red-500',
    bgColor: 'bg-red-500/10',
  },
  documents: {
    icon: DocumentTextIcon,
    color: 'text-blue-500',
    bgColor: 'bg-blue-500/10',
  },
  images: {
    icon: GalleryIcon,
    color: 'text-purple-500',
    bgColor: 'bg-purple-500/10',
  },
  archives: {
    icon: ArchiveMinimalisticIcon,
    color: 'text-amber-500',
    bgColor: 'bg-amber-500/10',
  },
  programs: {
    icon: BoxIcon,
    color: 'text-cyan-500',
    bgColor: 'bg-cyan-500/10',
  },
  code: {
    icon: ProgrammingIcon,
    color: 'text-emerald-500',
    bgColor: 'bg-emerald-500/10',
  },
  data: {
    icon: DatabaseIcon,
    color: 'text-indigo-500',
    bgColor: 'bg-indigo-500/10',
  },
  games: {
    icon: GamepadIcon,
    color: 'text-pink-500',
    bgColor: 'bg-pink-500/10',
  },
};

// Default icon for unknown categories
export const DEFAULT_CATEGORY_ICON: CategoryIconConfig = {
  icon: Folder2Icon,
  color: 'text-muted-foreground',
  bgColor: 'bg-muted',
};

// Get icon config by category ID or name
export function getCategoryIcon(id: string, name?: string): CategoryIconConfig {
  // Check by ID first
  if (CATEGORY_ICONS[id.toLowerCase()]) {
    return CATEGORY_ICONS[id.toLowerCase()];
  }
  
  // Check by name
  if (name) {
    const normalizedName = name.toLowerCase();
    for (const [key, config] of Object.entries(CATEGORY_ICONS)) {
      if (normalizedName.includes(key)) {
        return config;
      }
    }
  }
  
  return DEFAULT_CATEGORY_ICON;
}

// Icon picker options for category dialog - using Solar icons with labels
export interface IconOption {
  id: string;
  icon: CategoryIconComponent;
  label: string;
}

export const ICON_OPTIONS: IconOption[] = [
  { id: 'folder', icon: Folder2Icon, label: 'Folder' },
  { id: 'music', icon: MusicNoteIcon, label: 'Music' },
  { id: 'film', icon: ClapperboardPlayIcon, label: 'Video' },
  { id: 'file-text', icon: DocumentTextIcon, label: 'Document' },
  { id: 'image', icon: GalleryIcon, label: 'Image' },
  { id: 'archive', icon: ArchiveMinimalisticIcon, label: 'Archive' },
  { id: 'box', icon: BoxIcon, label: 'Program' },
  { id: 'code', icon: ProgrammingIcon, label: 'Code' },
  { id: 'database', icon: DatabaseIcon, label: 'Data' },
  { id: 'gamepad-2', icon: GamepadIcon, label: 'Game' },
];

export function getIconComponent(iconId: string): CategoryIconComponent {
  const option = ICON_OPTIONS.find(opt => opt.id === iconId);
  return option?.icon || Folder2Icon;
}
