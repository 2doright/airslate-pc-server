import { useEffect, useState } from 'react';

const PINNED_KEY = 'airslate.sidebar-pinned';
const AUTO_EXPAND_KEY = 'airslate.sidebar-auto-expand';

export interface SidebarPreferences {
  /** The sidebar stays expanded and takes its place in the layout. */
  pinned: boolean;
  setPinned: (pinned: boolean | ((value: boolean) => boolean)) => void;
  /** While unpinned, hovering or focusing the rail expands it over the content. */
  autoExpand: boolean;
  setAutoExpand: (enabled: boolean) => void;
}

export function useSidebarPreferences(): SidebarPreferences {
  const [pinned, setPinned] = useState(() => localStorage.getItem(PINNED_KEY) === 'true');
  const [autoExpand, setAutoExpand] = useState(() => localStorage.getItem(AUTO_EXPAND_KEY) !== 'false');

  useEffect(() => {
    localStorage.setItem(PINNED_KEY, String(pinned));
  }, [pinned]);

  useEffect(() => {
    localStorage.setItem(AUTO_EXPAND_KEY, String(autoExpand));
  }, [autoExpand]);

  return { pinned, setPinned, autoExpand, setAutoExpand };
}
