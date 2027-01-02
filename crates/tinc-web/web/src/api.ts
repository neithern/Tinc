import type { MeResponse, PanesListResponse } from "./types";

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

export async function approvePane(pane: number, text?: string): Promise<void> {
  await apiFetch(`/api/panes/${pane}/approve`, {
    method: "POST",
    body: JSON.stringify(text !== undefined ? { text } : {}),
  });
}

export async function sendPaneInput(
  pane: number,
  text: string,
  options: { paste?: boolean; enter?: boolean } = {},
): Promise<void> {
  await apiFetch(`/api/panes/${pane}/send`, {
    method: "POST",
    body: JSON.stringify({
      text,
      paste: options.paste ?? false,
      enter: options.enter ?? false,
    }),
  });
}

export async function createPane(cwd?: string, cmd?: string): Promise<void> {
  await apiFetch("/api/panes", {
    method: "POST",
    body: JSON.stringify({ cwd, cmd }),
  });
}

export async function splitPane(pane: number, direction: "h" | "v" = "h"): Promise<void> {
  await apiFetch(`/api/panes/${pane}/split`, {
    method: "POST",
    body: JSON.stringify({ direction }),
  });
}

export async function focusPane(pane: number): Promise<void> {
  await apiFetch(`/api/panes/${pane}/focus`, { method: "POST" });
}

export async function clearPane(pane: number): Promise<void> {
  await apiFetch(`/api/panes/${pane}/clear`, { method: "POST" });
}

export async function closePane(pane: number): Promise<void> {
  await apiFetch(`/api/panes/${pane}`, { method: "DELETE" });
}
