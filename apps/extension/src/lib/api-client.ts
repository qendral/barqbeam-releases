import type {
  ShowDialogRequest,
  ShowDialogResponse,
  ShowBatchDialogRequest,
  StatusResponse,
  Queue,
  Download,
} from '@/types';
import type {
  DetectedMedia,
  MediaDownloadRequest,
  MediaDownloadResponse,
  PlaylistInfo,
} from '@/lib/media-types';

// ============================================================================
// WebSocket event types — matches Rust WsEvent struct exactly
// ============================================================================

export interface WsEvent {
  type: string;
  id?: string;
  downloaded?: number;
  total?: number | null;
  speed?: number;
  eta?: number | null;
  status?: string;
  message?: string;
  request_id?: string;
  page_url?: string;
}

export type WsEventHandler = (event: WsEvent) => void;

export interface BarqBeamClientOptions {
  port: number;
  onConnect?: () => void;
  onDisconnect?: () => void;
  onEvent?: WsEventHandler;
  onError?: (error: string) => void;
}

// ============================================================================
// BarqBeam Client
//
// Architecture:
//   HTTP REST is the PRIMARY transport for all commands.
//   WebSocket is OPTIONAL — used only for receiving real-time events
//   (progress, status changes) from the desktop app.
//   All actual operations (add, pause, resume, cancel, query) go through HTTP.
// ============================================================================

export class BarqBeamClient {
  private ws: WebSocket | null = null;
  private options: BarqBeamClientOptions;
  private isConnecting = false;
  private keepaliveInterval: ReturnType<typeof setInterval> | null = null;
  private intentionalClose = false;
  private authToken: string | null = null;
  private tokenPromise: Promise<string | null> | null = null;

  constructor(options: BarqBeamClientOptions) {
    this.options = options;
  }

  private get baseUrl(): string {
    return `http://127.0.0.1:${this.options.port}`;
  }

  private get wsUrl(): string {
    return `ws://127.0.0.1:${this.options.port}/ws`;
  }

  /**
   * Whether the WebSocket is currently open.
   * Note: HTTP calls work even when WS is down.
   */
  get isConnected(): boolean {
    return this.ws?.readyState === WebSocket.OPEN;
  }

  // ==========================================================================
  // WebSocket — event stream only
  // ==========================================================================

  private async ensureAuthToken(forceRefresh = false): Promise<string | null> {
    if (!forceRefresh && this.authToken) {
      return this.authToken;
    }
    if (this.tokenPromise) {
      return this.tokenPromise;
    }

    this.tokenPromise = (async () => {
      try {
        const res = await (browser.runtime as any).sendNativeMessage('com.barqbeam.host', {
          action: 'get_token',
          port: this.options.port,
        });
        if (res?.token && typeof res.token === 'string') {
          this.authToken = res.token;
          return this.authToken;
        }
      } catch {
        // Native messaging may not be registered yet — fall back to extension-origin registration.
      }

      const extId = browser.runtime?.id;
      if (extId) {
        try {
          const resp = await fetch(`${this.baseUrl}/api/native-host/register`, {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ extension_id: extId }),
            signal: AbortSignal.timeout(5000),
          });
          if (resp.ok) {
            const data = (await resp.json()) as { success?: boolean; token?: string };
            if (data?.token && typeof data.token === 'string') {
              this.authToken = data.token;
              return this.authToken;
            }
          }
        } catch {
          /* ignore */
        }
      }
      return null;
    })();

    try {
      return await this.tokenPromise;
    } finally {
      this.tokenPromise = null;
    }
  }

  /**
   * Open a WebSocket connection for real-time events.
   * Returns true if the WS connected successfully.
   */
  async connect(): Promise<boolean> {
    if (this.isConnecting || this.isConnected) {
      return this.isConnected;
    }

    this.isConnecting = true;
    this.intentionalClose = false;
    const token = await this.ensureAuthToken();

    return new Promise<boolean>((resolve) => {
      try {
        const targetWsUrl = token
          ? `${this.wsUrl}?token=${encodeURIComponent(token)}`
          : this.wsUrl;
        this.ws = new WebSocket(targetWsUrl);

        const timeout = setTimeout(() => {
          if (this.isConnecting) {
            this.isConnecting = false;
            this.ws?.close();
            resolve(false);
          }
        }, 3000);

        this.ws.onopen = () => {
          clearTimeout(timeout);
          console.log('[BarqBeam] WebSocket connected');
          this.isConnecting = false;
          this.startKeepalive();
          this.options.onConnect?.();
          resolve(true);
        };

        this.ws.onclose = () => {
          clearTimeout(timeout);
          console.log('[BarqBeam] WebSocket closed');
          this.isConnecting = false;
          this.stopKeepalive();
          this.ws = null;
          if (!this.intentionalClose) {
            this.options.onDisconnect?.();
          }
        };

        this.ws.onerror = () => {
          clearTimeout(timeout);
          this.isConnecting = false;
          resolve(false);
        };

        this.ws.onmessage = (event) => {
          try {
            const data = event.data as string;
            // Handle pong keepalive response
            if (data === '"pong"' || data === 'pong') {
              return;
            }
            const wsEvent: WsEvent = JSON.parse(data);
            this.handleWsEvent(wsEvent);
          } catch (error) {
            console.error('[BarqBeam] Failed to parse WS message:', error);
          }
        };
      } catch (error) {
        console.error('[BarqBeam] Failed to create WebSocket:', error);
        this.isConnecting = false;
        resolve(false);
      }
    });
  }

  /**
   * Gracefully close the WebSocket.
   */
  disconnect(): void {
    this.intentionalClose = true;
    this.stopKeepalive();
    if (this.ws) {
      this.ws.close();
      this.ws = null;
    }
  }

  /**
   * Send periodic pings to keep the connection alive and detect stale sockets.
   */
  private startKeepalive(): void {
    this.stopKeepalive();
    this.keepaliveInterval = setInterval(() => {
      if (this.ws?.readyState === WebSocket.OPEN) {
        try {
          this.ws.send('"ping"');
        } catch {
          // Socket dead — close will fire and trigger onDisconnect
          this.ws?.close();
        }
      }
    }, 25_000); // 25s — well within typical 30s idle timeouts
  }

  private stopKeepalive(): void {
    if (this.keepaliveInterval) {
      clearInterval(this.keepaliveInterval);
      this.keepaliveInterval = null;
    }
  }

  /**
   * Route incoming WS events to callbacks.
   */
  private handleWsEvent(event: WsEvent): void {
    switch (event.type) {
      case 'progress':
        if (event.id) {
          this.options.onEvent?.(event);
        }
        break;
      case 'status_changed':
      case 'download_added':
        this.options.onEvent?.(event);
        break;
      case 'error':
        this.options.onError?.(event.message || 'Unknown error');
        break;
      default:
        // Forward any unknown event types too
        this.options.onEvent?.(event);
    }
  }

  // ==========================================================================
  // HTTP REST — primary transport for all operations
  // ==========================================================================

  private async httpRequest<T>(
    method: 'GET' | 'POST' | 'DELETE',
    path: string,
    body?: unknown,
    retried = false,
  ): Promise<T> {
    const reqHeaders: Record<string, string> = {
      'Content-Type': 'application/json',
    };
    const skipAuth = path === '/api/native-host/register' || path === '/ping';
    if (!skipAuth) {
      const token = await this.ensureAuthToken();
      if (token) {
        reqHeaders['X-BarqBeam-Token'] = token;
      }
    }

    const response = await fetch(`${this.baseUrl}${path}`, {
      method,
      headers: reqHeaders,
      body: body ? JSON.stringify(body) : undefined,
      signal: AbortSignal.timeout(10_000),
    });

    if (response.status === 401 && !retried && !skipAuth) {
      this.authToken = null;
      await this.ensureAuthToken(true);
      return this.httpRequest<T>(method, path, body, true);
    }

    if (!response.ok) {
      const text = await response.text();
      throw new Error(text || `HTTP ${response.status}`);
    }

    return response.json();
  }

  // ==========================================================================
  // Public API — all go through HTTP
  // ==========================================================================

  /**
   * Quick health check — is the desktop app running?
   */
  async ping(): Promise<boolean> {
    try {
      const response = await fetch(`${this.baseUrl}/ping`, {
        method: 'GET',
        signal: AbortSignal.timeout(2000),
      });
      return response.ok;
    } catch {
      return false;
    }
  }

  async getStatus(): Promise<StatusResponse | null> {
    try {
      return await this.httpRequest<StatusResponse>('GET', '/api/status');
    } catch {
      return null;
    }
  }

  async getQueues(): Promise<Queue[]> {
    try {
      return await this.httpRequest<Queue[]>('GET', '/api/queues');
    } catch (error) {
      console.error('[BarqBeam] Failed to get queues:', error);
      return [];
    }
  }

  async getDownloads(): Promise<Download[]> {
    try {
      return await this.httpRequest<Download[]>('GET', '/api/downloads');
    } catch (error) {
      console.error('[BarqBeam] Failed to get downloads:', error);
      return [];
    }
  }

  async addDownload(request: ShowDialogRequest): Promise<ShowDialogResponse> {
    return this.showDialog(request);
  }

  /**
   * Show the single download dialog in the desktop app.
   * Does NOT start the download — opens the dialog for user confirmation.
   */
  async showDialog(request: ShowDialogRequest): Promise<ShowDialogResponse> {
    try {
      return await this.httpRequest<ShowDialogResponse>('POST', '/api/show-dialog', request);
    } catch (error) {
      console.error('[BarqBeam] Failed to show dialog:', error);
      return {
        success: false,
        error: error instanceof Error ? error.message : 'Unknown error',
      };
    }
  }

  /**
   * Show the batch download dialog in the desktop app.
   * Sends multiple URLs at once; app opens batch import dialog.
   */
  async showBatchDialog(request: ShowBatchDialogRequest): Promise<ShowDialogResponse> {
    try {
      return await this.httpRequest<ShowDialogResponse>('POST', '/api/show-dialog/batch', request);
    } catch (error) {
      console.error('[BarqBeam] Failed to show batch dialog:', error);
      return {
        success: false,
        error: error instanceof Error ? error.message : 'Unknown error',
      };
    }
  }

  async pauseDownload(id: string): Promise<{ success: boolean; error?: string }> {
    try {
      return await this.httpRequest<{ success: boolean; error?: string }>(
        'POST',
        `/api/downloads/${id}/pause`,
      );
    } catch (error) {
      return {
        success: false,
        error: error instanceof Error ? error.message : 'Unknown error',
      };
    }
  }

  async resumeDownload(id: string): Promise<{ success: boolean; error?: string }> {
    try {
      return await this.httpRequest<{ success: boolean; error?: string }>(
        'POST',
        `/api/downloads/${id}/resume`,
      );
    } catch (error) {
      return {
        success: false,
        error: error instanceof Error ? error.message : 'Unknown error',
      };
    }
  }

  async cancelDownload(id: string): Promise<{ success: boolean; error?: string }> {
    try {
      return await this.httpRequest<{ success: boolean; error?: string }>(
        'POST',
        `/api/downloads/${id}/cancel`,
      );
    } catch (error) {
      return {
        success: false,
        error: error instanceof Error ? error.message : 'Unknown error',
      };
    }
  }

  /**
   * Send a media download request to the desktop app.
   * For direct files, opens the download dialog.
   * For HLS/DASH, the core engine handles segment download and merge.
   */
  async downloadMedia(request: MediaDownloadRequest): Promise<MediaDownloadResponse> {
    try {
      return await this.httpRequest<MediaDownloadResponse>('POST', '/api/media/download', request);
    } catch (error) {
      console.error('[BarqBeam] Failed to send media download:', error);
      return {
        success: false,
        error: error instanceof Error ? error.message : 'Unknown error',
      };
    }
  }

  async extractMedia(req: {
    page_url: string;
    video_id?: string;
    visitor_data?: string;
    cookies?: string;
    po_token?: string;
  }): Promise<{ success: boolean; media?: DetectedMedia; error?: string }> {
    try {
      return await this.httpRequest<{ success: boolean; media?: DetectedMedia; error?: string }>(
        'POST',
        '/api/media/extract',
        req,
      );
    } catch (error) {
      return {
        success: false,
        error: error instanceof Error ? error.message : 'Unknown error',
      };
    }
  }

  async showPlaylist(playlist: PlaylistInfo): Promise<ShowDialogResponse> {
    try {
      return await this.httpRequest<ShowDialogResponse>('POST', '/api/playlist/show', { playlist });
    } catch (error) {
      console.error('[BarqBeam] Failed to show playlist dialog:', error);
      return {
        success: false,
        error: error instanceof Error ? error.message : 'Unknown error',
      };
    }
  }

  async registerNativeHost(extensionId: string): Promise<boolean> {
    try {
      const res = await this.httpRequest<{ success: boolean; token?: string }>(
        'POST',
        '/api/native-host/register',
        { extension_id: extensionId },
      );
      if (res.token && typeof res.token === 'string') {
        this.authToken = res.token;
      }
      return res.success;
    } catch {
      return false;
    }
  }

  async sendWsResponse(requestId: string, media: DetectedMedia | null): Promise<void> {
    const payload = { request_id: requestId, media };
    try {
      if (this.ws?.readyState === WebSocket.OPEN) {
        this.ws.send(JSON.stringify(payload));
        return;
      }
    } catch {
      /* fallback to HTTP */
    }
    try {
      await this.httpRequest('POST', '/api/ws-response', payload);
    } catch (error) {
      console.warn('[BarqBeam] Failed to send ws-response:', error);
    }
  }

  async tryWakeNativeHost(): Promise<boolean> {
    try {
      const res = await (browser.runtime as any).sendNativeMessage('com.barqbeam.host', {
        action: 'wake',
        port: this.options.port,
      });
      if (res?.token && typeof res.token === 'string') {
        this.authToken = res.token;
      }
      return Boolean(res?.ok && res?.awake);
    } catch {
      return false;
    }
  }
}

// ============================================================================
// Singleton
// ============================================================================

let clientInstance: BarqBeamClient | null = null;

/**
 * Get or create the singleton BarqBeam client.
 * Options are only used when creating the first instance.
 */
export function getBarqBeamClient(options?: Partial<BarqBeamClientOptions>): BarqBeamClient {
  if (!clientInstance) {
    clientInstance = new BarqBeamClient({
      port: options?.port || 7899,
      ...options,
    });
  }
  return clientInstance;
}

/**
 * Reset the client (used when port changes or for testing).
 */
export function resetBarqBeamClient(): void {
  clientInstance?.disconnect();
  clientInstance = null;
}
