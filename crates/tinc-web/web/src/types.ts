export interface MeResponse {
  ok: boolean;
  authenticated: boolean;
  auth: "none" | "password";
  csrf?: string;
  mode: "bridge" | "daemon" | string;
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
  keep_alive?: boolean;
  session_id?: string;
  env?: string;
  tag?: string;
  agent?: string;
  status?: ProgramStatus;
}

export interface PanesListResponse {
  ok: boolean;
  panes: PaneInfo[];
}

export interface CommandBlockInfo {
  id: number;
  cmd: string;
  running: boolean;
  exit?: number;
  duration_ms?: number;
}

export interface ThemeSpec {
  id: string;
  name_zh: string;
  name_en: string;
  dark: boolean;
  frame: string;
  card: string;
  popup: string;
  text: string;
  text_muted: string;
  text_dim: string;
  accent: string;
  accent_fill: string;
  selection: string;
  error: string;
  warning: string;
  done: string;
  ansi: string[];
}

export interface BuiltinAgentSpec {
  name: string;
  cmd: string;
}

export interface ThemesCatalog {
  ok: boolean;
  badges_dark: string[];
  badges_light: string[];
  agents: BuiltinAgentSpec[];
  themes: ThemeSpec[];
}
