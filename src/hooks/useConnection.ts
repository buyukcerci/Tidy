import { useCallback, useEffect, useRef, useState } from "react";
import {
  beginGoogleConnect,
  cancelGoogleConnect,
  disconnectGoogleAccount,
  getConnectionStatus,
  type ConnectionStatus,
  type DisconnectOutcome,
} from "../lib/oauth";

const RETRY_DELAY_MS = 30_000;

export function useConnection() {
  const [status, setStatus] = useState<ConnectionStatus | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [connecting, setConnecting] = useState(false);
  // The last sign-in or disconnect that failed. Shown in a banner whatever
  // state the account is in, so a failed Reconnect is never silent.
  const [actionError, setActionError] = useState<string | null>(null);
  const [disconnecting, setDisconnecting] = useState(false);
  const cancelledRef = useRef(false);

  const refresh = useCallback(async () => {
    try {
      setStatus(await getConnectionStatus());
      setStatusError(null);
    } catch (error) {
      setStatusError(String(error));
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // Google or the keychain was briefly unreachable: check again on a timer
  // instead of waiting for the next user action.
  const retryPending = status?.authentication === "temporarily_unavailable";
  useEffect(() => {
    if (!retryPending) {
      return;
    }
    const timer = window.setTimeout(() => void refresh(), RETRY_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [retryPending, status, refresh]);

  const connect = useCallback(async () => {
    cancelledRef.current = false;
    setActionError(null);
    setConnecting(true);
    try {
      await beginGoogleConnect();
    } catch (error) {
      if (!cancelledRef.current) {
        setActionError(String(error));
      }
    } finally {
      setConnecting(false);
      await refresh();
    }
  }, [refresh]);

  const cancelConnect = useCallback(() => {
    cancelledRef.current = true;
    void cancelGoogleConnect();
  }, []);

  const disconnect = useCallback(
    async (eraseLocalData: boolean): Promise<DisconnectOutcome | null> => {
      setActionError(null);
      setDisconnecting(true);
      try {
        const outcome = await disconnectGoogleAccount(eraseLocalData);
        await refresh();
        return outcome;
      } catch (error) {
        setActionError(String(error));
        await refresh();
        return null;
      } finally {
        setDisconnecting(false);
      }
    },
    [refresh]
  );

  const dismissActionError = useCallback(() => setActionError(null), []);

  return {
    status,
    statusError,
    connecting,
    actionError,
    dismissActionError,
    disconnecting,
    refresh,
    connect,
    cancelConnect,
    disconnect,
  };
}