import { getVersion } from '@tauri-apps/api/app';
import { Channel, invoke } from '@tauri-apps/api/core';

export interface AppUpdateInfo {
  currentVersion: string;
  availableVersion: string;
  notes: string;
}

export interface UpdateDownloadProgress {
  downloadedBytes: number;
  contentLength: number | null;
}

interface AppUpdateDto {
  currentVersion: string;
  version: string;
  notes: string;
}

export async function getCurrentAppVersion(): Promise<string> {
  return getVersion();
}

/** Checks the update channel saved in settings; the app keeps the found update for installing. */
export async function checkForAppUpdate(): Promise<{ available: boolean; info: AppUpdateInfo }> {
  const currentVersion = await getCurrentAppVersion();
  const update = await invoke<AppUpdateDto | null>('check_app_update');

  return {
    available: update !== null,
    info: {
      currentVersion: update?.currentVersion ?? currentVersion,
      availableVersion: update?.version ?? currentVersion,
      notes: update?.notes ?? '',
    },
  };
}

/** Downloads, verifies and installs the checked update, then the app restarts itself. */
export async function installAppUpdate(onProgress: (progress: UpdateDownloadProgress) => void): Promise<void> {
  const progress = new Channel<UpdateDownloadProgress>();
  progress.onmessage = onProgress;
  await invoke('install_app_update', { onProgress: progress });
}

export function updateErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
