export interface MeResponse {
  ok: boolean;
  authenticated: boolean;
  auth: "none" | "password";
  csrf?: string;
  mode: string;
  version: string;
  base_path: string;
  desktop_connected: boolean;
}

export interface ProgramStatus {
  state: "idle" | "working" | "blocked" | "done" | "error";
  kind?: "permission" | "question" | "auth";
  progress?: number;
  app?: string;
  title?: string;
  msg?: string;
}

export interface PaneInfo {
  window: number;
  tab: number;
  pane: number;
  active: boolean;
  focused: boolean;
  title: string;
  label: string;
  cwd: string;
  process: string;
  cols: number;
  rows: number;
  ended: boolean;
  locked: boolean;
  tag?: string;
  agent?: string;
  status?: ProgramStatus;
}

export interface PanesListResponse {
  ok: boolean;
  panes: PaneInfo[];
}

export type ThemeMode = "dark" | "light";
