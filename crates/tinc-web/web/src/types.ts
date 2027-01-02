export interface DesktopDefaults {
  theme_mode: "auto" | "dark" | "light";
  dark_theme: string;
  light_theme: string;
  font_size: number;
  line_height: number;
  cursor_style: "block" | "bar" | "underline";
  cursor_blinking: boolean;
  scrollback: number;
  minimum_contrast: number;
  terminal_padding: number;
  sidebar_open: boolean;
}

export interface MeResponse {
  ok: boolean;
  authenticated: boolean;
  auth: "none" | "password";
  csrf?: string;
  mode: "bridge" | "daemon" | string;
  version: string;
  base_path: string;
  desktop_connected: boolean;
  access_url?: string;
  access_urls?: string[];
  defaults?: DesktopDefaults;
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
  name?: string;
  cwd: string;
  process: string;
  cols: number;
  rows: number;
  ended: boolean;
  exit_code?: number;
  locked: boolean;
  keep_alive?: boolean;
  session_id?: string;
  env?: string;
  tag?: string;
  agent?: string;
  status?: ProgramStatus;
  running_block?: { id: number; cmd: string };
  last_block?: { id: number; cmd: string; exit: number; duration_ms?: number };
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
