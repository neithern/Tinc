import type { CommandBlockInfo, MeResponse, PanesListResponse, ThemesCatalog } from "./types";

let csrfToken: string | null = null;

export function getBasePath(): string {
  const meta = document.querySelector<HTMLMetaElement>('meta[name="tinc-base-path"]');
  const raw = meta?.content?.trim() ?? "";
  if (!raw || raw === "/") return "";
  return raw.endsWith("/") ? raw.slice(0, -1) : raw;
}

export function setCsrfToken(token: string | null): void {
  csrfToken = token;
}

export function apiUrl(path: string): string {
  return `${getBasePath()}${path}`;
}

export function wsUrl(path: string): string {
  const proto = location.protocol === "https:" ? "wss:" : "ws:";
  return `${proto}//${location.host}${getBasePath()}${path}`;
}

export async function apiFetch<T = { ok: boolean }>(
  path: string,
  init: RequestInit = {},
): Promise<T> {
  const headers = new Headers(init.headers);
  if (init.body && !headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }
  const method = (init.method ?? "GET").toUpperCase();
  if (csrfToken && !["GET", "HEAD", "OPTIONS"].includes(method)) {
    headers.set("X-CSRF-Token", csrfToken);
  }
  const resp = await fetch(apiUrl(path), {
    ...init,
    headers,
    credentials: "same-origin",
  });
  const data = (await resp.json().catch(() => ({ ok: false, error: resp.statusText }))) as T & {
    ok?: boolean;
    error?: string;
  };
  if (!resp.ok || data.ok === false) {
    throw new Error(data.error || `请求失败 (${resp.status})`);
  }
  return data;
}

export async function fetchMe(): Promise<MeResponse> {
  const res = await apiFetch<MeResponse>("/api/me");
  if (res.csrf) {
    setCsrfToken(res.csrf);
  }
  return res;
}

export async function fetchThemes(): Promise<ThemesCatalog> {
  return apiFetch<ThemesCatalog>("/api/themes");
}

export async function applyBackendTheme(id: string): Promise<void> {
  await apiFetch("/api/theme", {
    method: "POST",
    body: JSON.stringify({ id }),
  }).catch(() => {});
}

export async function login(password: string): Promise<void> {
  const res = await apiFetch<{ ok: boolean; csrf: string }>("/api/login", {
    method: "POST",
    body: JSON.stringify({ password }),
  });
  setCsrfToken(res.csrf);
}

export async function logout(): Promise<void> {
  await apiFetch("/api/logout", { method: "POST" });
  setCsrfToken(null);
}

export async function issueWsTicket(): Promise<string> {
  const res = await apiFetch<{ ok: boolean; ticket: string }>("/api/ws-ticket", {
    method: "POST",
  });
  return res.ticket;
}

export async function fetchPanes(): Promise<PanesListResponse> {
  return apiFetch<PanesListResponse>("/api/panes");
}

export async function fetchPaneBlocks(pane: number): Promise<CommandBlockInfo[]> {
  const res = await apiFetch<{ ok: boolean; blocks: CommandBlockInfo[] }>(
    `/api/panes/${pane}/blocks`,
  );
  return res.blocks ?? [];
}

export async function approvePane(pane: number, text?: string): Promise<void> {
  await apiFetch(`/api/panes/${pane}/approve`, {
    method: "POST",
    body: JSON.stringify(text !== undefined ? { text } : {}),
  });
}

export async function togglePaneLock(pane: number, locked?: boolean): Promise<boolean> {
  const res = await apiFetch<{ ok: boolean; locked: boolean }>(`/api/panes/${pane}/lock`, {
    method: "POST",
    body: JSON.stringify(locked !== undefined ? { locked } : {}),
  });
  return res.locked;
}

export async function restartPane(pane: number): Promise<number | null> {
  const res = await apiFetch<{ ok: boolean; pane?: number }>(`/api/panes/${pane}/restart`, {
    method: "POST",
  });
  return typeof res.pane === "number" ? res.pane : null;
}

export async function createPane(cwd?: string, cmd?: string, tag?: string): Promise<number | null> {
  const res = await apiFetch<{ ok: boolean; pane?: number }>("/api/panes", {
    method: "POST",
    body: JSON.stringify({ cwd, cmd, tag }),
  });
  return typeof res.pane === "number" ? res.pane : null;
}

export async function splitPane(
  pane: number,
  direction: "h" | "v" = "h",
  cwd?: string,
): Promise<number | null> {
  const res = await apiFetch<{ ok: boolean; pane?: number }>(`/api/panes/${pane}/split`, {
    method: "POST",
    body: JSON.stringify({ direction, cwd }),
  });
  return typeof res.pane === "number" ? res.pane : null;
}

export async function focusPane(pane: number): Promise<void> {
  await apiFetch(`/api/panes/${pane}/focus`, { method: "POST" });
}

export async function clearPane(pane: number): Promise<void> {
  await apiFetch(`/api/panes/${pane}/clear`, { method: "POST" });
}

export async function renamePane(pane: number, name: string): Promise<void> {
  await apiFetch(`/api/panes/${pane}/rename`, {
    method: "POST",
    body: JSON.stringify({ name }),
  });
}

export async function closePane(pane: number): Promise<void> {
  await apiFetch(`/api/panes/${pane}`, { method: "DELETE" });
}
