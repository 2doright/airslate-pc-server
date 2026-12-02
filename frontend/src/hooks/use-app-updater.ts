import { useCallback, useEffect, useRef, useState } from 'react';
import {
  checkForAppUpdate,
  getCurrentAppVersion,
  installAppUpdate,
  updateErrorMessage,
  type AppUpdateInfo,
  type UpdateDownloadProgress,
} from '../lib/updater';

export type AppDistribution = 'installed' | 'portable' | 'appImage';
export type UpdatePhase = 'idle' | 'checking' | 'up-to-date' | 'available' | 'installing' | 'error';

export interface AppUpdaterState {
  supported: boolean;
  phase: UpdatePhase;
  currentVersion: string | null;
  info: AppUpdateInfo | null;
  error: string | null;
  progress: number | null;
  checkForUpdates: () => Promise<void>;
  installUpdate: () => Promise<void>;
}

export function useAppUpdater(distribution: AppDistribution | undefined, supported: boolean): AppUpdaterState {
  const [phase, setPhase] = useState<UpdatePhase>('idle');
  const [currentVersion, setCurrentVersion] = useState<string | null>(null);
  const [info, setInfo] = useState<AppUpdateInfo | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState<number | null>(null);
  const [available, setAvailable] = useState(false);
  const initialCheckStarted = useRef(false);
  const busyRef = useRef(false);

  const checkForUpdates = useCallback(async () => {
    if (!supported || busyRef.current) return;
    busyRef.current = true;

    setPhase('checking');
    setError(null);
    setProgress(null);

    try {
      const result = await checkForAppUpdate();
      setCurrentVersion(result.info.currentVersion);
      setInfo(result.info);
      setAvailable(result.available);
      setPhase(result.available ? 'available' : 'up-to-date');
    } catch (reason) {
      setPhase('error');
      setError(updateErrorMessage(reason));
    } finally {
      busyRef.current = false;
    }
  }, [supported]);

  const installUpdateNow = useCallback(async () => {
    if (!supported || !available || distribution === 'portable' || busyRef.current) return;
    busyRef.current = true;

    setPhase('installing');
    setError(null);
    setProgress(null);

    const onProgress = ({ downloadedBytes, contentLength }: UpdateDownloadProgress) => {
      setProgress(contentLength ? Math.min(downloadedBytes / contentLength, 1) : null);
    };

    try {
      await installAppUpdate(onProgress);
    } catch (reason) {
      setPhase('error');
      setError(updateErrorMessage(reason));
    } finally {
      busyRef.current = false;
    }
  }, [available, distribution, supported]);

  useEffect(() => {
    void getCurrentAppVersion().then(setCurrentVersion).catch(() => undefined);
  }, []);

  useEffect(() => {
    if (!supported || !distribution || initialCheckStarted.current) return;
    initialCheckStarted.current = true;
    const timer = window.setTimeout(() => {
      void checkForUpdates().catch(() => undefined);
    }, 1_500);
    return () => window.clearTimeout(timer);
  }, [checkForUpdates, distribution, supported]);

  return {
    supported,
    phase,
    currentVersion,
    info,
    error,
    progress,
    checkForUpdates,
    installUpdate: installUpdateNow,
  };
}
