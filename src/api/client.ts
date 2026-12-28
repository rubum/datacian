/**
 * Engine client facade for the Datacian workbench.
 *
 * The workbench has two interchangeable backends behind the `EngineClient`
 * contract from `@/types`:
 *
 *   - `native`  : the Rust HTTP server (`crates/datacian/src/server.rs`), reached
 *                 over `/api/query`, `/api/schema`, `/api/health`, `/api/functions`.
 *   - `browser` : the in-page Datacql fallback (`./localEngine`) used when no
 *                 native server answers, or when the user pins local mode.
 *
 * `client` routes each call to whichever backend is active. Detection is a
 * single health probe with a short timeout so boot never hangs on a dead port.
 */
import type {
  ApiError,
  ApiResponse,
  EngineClient,
  EngineMode,
  FunctionInfo,
  HealthInfo,
  QueryResult,
  SchemaSnapshot,
  TableInfo,
} from '@/types';
import { createLocalEngine } from './localEngine';

interface ClientConfig {
  baseUrl: string;
  token: string;
  probeTimeoutMs: number;
}

const envToken = (() => {
  try {
    const value = import.meta.env?.VITE_DATACIAN_TOKEN;
    return typeof value === 'string' ? value : '';
  } catch {
    return '';
  }
})();

const config: ClientConfig = {
  baseUrl: '',
  token: envToken,
  probeTimeoutMs: 1500,
};

let activeMode: EngineMode = 'detecting';
let preferLocal = false;
let probe: Promise<EngineMode> | null = null;

const listeners = new Set<(mode: EngineMode) => void>();
const local = createLocalEngine();

function notify(): void {
  for (const listener of [...listeners]) {
    try {
      listener(activeMode);
    } catch {
      // A broken subscriber must never wedge detection or a query.
    }
  }
}

function setMode(next: EngineMode): EngineMode {
  if (next !== activeMode) {
    activeMode = next;
    notify();
  }
  return activeMode;
}

/** Overrides the API origin, bearer token, or probe timeout (tests, embedding). */
export function configureClient(opts: { baseUrl?: string; token?: string; probeTimeoutMs?: number }): void {
  if (typeof opts.baseUrl === 'string') {
    config.baseUrl = opts.baseUrl.replace(/\/+$/, '');
  }
  if (typeof opts.token === 'string') {
    config.token = opts.token;
  }
  if (typeof opts.probeTimeoutMs === 'number' && opts.probeTimeoutMs > 0) {
    config.probeTimeoutMs = opts.probeTimeoutMs;
  }
}

export function getActiveMode(): EngineMode {
  return activeMode;
}

export function setPreferLocal(value: boolean): void {
  preferLocal = value;
  probe = null;
  if (value) {
    setMode('browser');
  } else {
    setMode('detecting');
  }
}

export function subscribeEngineChange(listener: (mode: EngineMode) => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function url(path: string): string {
  return `${config.baseUrl}${path}`;
}

function authHeaders(): Record<string, string> {
  return config.token ? { 'x-datacian-token': config.token } : {};
}

async function probeNative(): Promise<boolean> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), config.probeTimeoutMs);
  try {
    const response = await fetch(url('/api/health'), {
      method: 'GET',
      headers: { accept: 'application/json', ...authHeaders() },
      signal: controller.signal,
    });
    if (!response.ok) return false;
    const body = (await response.json()) as Partial<HealthInfo>;
    return body.ok === true && typeof body.runtime === 'string';
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Resolves the active engine. `force` re-probes even when a mode is cached
 * (used by the engine toggle and the detection hint).
 */
export function detectEngine(force = false): Promise<EngineMode> {
  if (preferLocal) {
    return Promise.resolve(setMode('browser'));
  }
  if (!force && activeMode !== 'detecting') {
    return Promise.resolve(activeMode);
  }
  if (!force && probe) {
    return probe;
  }
  probe = probeNative().then((native) => setMode(native ? 'native' : 'browser'));
  return probe;
}

async function ensureMode(): Promise<Exclude<EngineMode, 'detecting'>> {
  const mode = activeMode === 'detecting' ? await detectEngine() : activeMode;
  return mode === 'native' ? 'native' : 'browser';
}

function errorFrom(err: unknown): ApiError {
  if (err instanceof Error) {
    return { code: 'NETWORK_ERROR', message: err.message, line: null, column: null };
  }
  return { code: 'NETWORK_ERROR', message: String(err), line: null, column: null };
}

async function getJson<T>(path: string): Promise<T> {
  const response = await fetch(url(path), {
    method: 'GET',
    headers: { accept: 'application/json', ...authHeaders() },
  });
  if (!response.ok) {
    throw new Error(`${path} responded with HTTP ${response.status}`);
  }
  return (await response.json()) as T;
}

async function executeNative(sql: string): Promise<ApiResponse> {
  let response: Response;
  try {
    response = await fetch(url('/api/query'), {
      method: 'POST',
      headers: { 'content-type': 'application/json', ...authHeaders() },
      body: JSON.stringify({ sql }),
    });
  } catch (err) {
    return { ok: false, engine: 'native', error: errorFrom(err) };
  }

  let body: unknown;
  try {
    body = await response.json();
  } catch {
    return {
      ok: false,
      engine: 'native',
      error: { code: `HTTP_${response.status}`, message: `unexpected response from /api/query`, line: null, column: null },
    };
  }

  if (isApiResponse(body)) {
    return body;
  }
  return {
    ok: false,
    engine: 'native',
    error: { code: `HTTP_${response.status}`, message: 'malformed response from /api/query', line: null, column: null },
  };
}

function isApiResponse(body: unknown): body is ApiResponse {
  if (typeof body !== 'object' || body === null) return false;
  const candidate = body as { ok?: unknown; results?: unknown; error?: unknown };
  if (candidate.ok === true) return Array.isArray(candidate.results);
  if (candidate.ok === false) return typeof candidate.error === 'object' && candidate.error !== null;
  return false;
}

function toResults(value: unknown): QueryResult[] {
  return Array.isArray(value) ? (value as QueryResult[]) : [];
}

export const client: EngineClient = {
  mode(): EngineMode {
    return activeMode;
  },

  async execute(sql: string): Promise<ApiResponse> {
    const mode = await ensureMode();
    if (mode === 'browser') {
      return local.execute(sql);
    }
    return executeNative(sql);
  },

  async schema(): Promise<SchemaSnapshot> {
    const mode = await ensureMode();
    if (mode === 'browser') {
      return local.schema();
    }
    const body = await getJson<{ version?: string; tables?: TableInfo[] }>('/api/schema');
    return { version: body.version ?? '0.1.0', tables: Array.isArray(body.tables) ? body.tables : [] };
  },

  async health(): Promise<HealthInfo> {
    const mode = await ensureMode();
    if (mode === 'browser') {
      return local.health();
    }
    const body = await getJson<HealthInfo>('/api/health');
    return {
      ok: body.ok === true,
      engine: body.engine ?? 'datacian',
      version: body.version ?? '0.1.0',
      runtime: body.runtime ?? 'native',
    };
  },

  async functions(): Promise<FunctionInfo[]> {
    const mode = await ensureMode();
    if (mode === 'browser') {
      return local.functions();
    }
    const body = await getJson<{ functions?: FunctionInfo[] }>('/api/functions');
    return Array.isArray(body.functions) ? body.functions : [];
  },
};

/** Exposed for tests: unwraps the `results` array of an OK response. */
export function resultsOf(response: ApiResponse): QueryResult[] {
  return response.ok ? toResults(response.results) : [];
}
