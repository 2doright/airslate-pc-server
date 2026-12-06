import { useEffect, useState } from 'react';

const PINNED_KEY = 'airslate.sidebar-pinned';
// Written only when the user flips the switch, so the default stays off until they choose otherwise.
const AUTO_EXPAND_KEY = 'airslate.sidebar-hover-expand';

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
  const [autoExpand, setAutoExpandState] = useState(() => localStorage.getItem(AUTO_EXPAND_KEY) === 'true');

  useEffect(() => {
    localStorage.setItem(PINNED_KEY, String(pinned));
  }, [pinned]);

  const setAutoExpand = (enabled: boolean) => {
    localStorage.setItem(AUTO_EXPAND_KEY, String(enabled));
    setAutoExpandState(enabled);
  };

  return { pinned, setPinned, autoExpand, setAutoExpand };
}
