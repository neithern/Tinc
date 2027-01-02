import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import {
  applyBackendTheme,
  approvePane,
  clearPane,
  closePane,
  createPane,
  fetchMe,
  fetchPanes,
  fetchThemes,
  focusPane,
  issueWsTicket,
  login,
  logout,
  renamePane,
  restartPane,
  splitPane,
  togglePaneLock,
  wsUrl,
} from "./api";
import { CommandPalette, type PaletteItem } from "./components/CommandPalette";
import { TerminalView } from "./components/TerminalView";
import {
  AgentIcon,
  CheckIcon,
  CloseIcon,
  GridIcon,
  LockIcon,
  LogoutIcon,
  PanelLeftIcon,
  PlusIcon,
  SparkleIcon,
  ThemeIcon,
} from "./components/icons";
import { applyThemeCssVars, envAccentColor, hexToRgba } from "./theme";
import type { DesktopDefaults, MeResponse, PaneInfo, ThemeSpec, ThemesCatalog } from "./types";

const DEFAULT_DESKTOP_OPTIONS: DesktopDefaults = {
  theme_mode: "auto",
  dark_theme: "winc-night",
  light_theme: "winc-day",
  font_size: 12,
  line_height: 20 / 13,
  cursor_style: "block",
  cursor_blinking: true,
  scrollback: 10000,
  minimum_contrast: 3,
  terminal_padding: 8,
  sidebar_open: false,
};

const THEME_STORAGE_KEY = "tinc-web-theme-id";
const SIDEBAR_STORAGE_KEY = "tinc-web-sidebar-open";
const SIDEBAR_WIDTH_STORAGE_KEY = "tinc-web-sidebar-width";
const DEFAULT_SIDEBAR_WIDTH = 260;
const MIN_SIDEBAR_WIDTH = 180;
const MAX_SIDEBAR_WIDTH = 420;

type SplitDirection = "h" | "v";

function paneHeading(pane: PaneInfo): string {
  return pane.label || pane.agent || pane.title || `Shell #${pane.pane}`;
}

/** 对齐桌面 `resolve_agent_pane_heading`：自定义名优先，其次 OSC 标题，再其次 Agent 名与标签。 */
function agentPaneHeading(pane: PaneInfo): string {
  const custom = pane.name?.trim();
  if (custom) return custom;
  const osc = pane.title?.trim();
  if (osc) return osc;
  return pane.agent || pane.label || `Shell #${pane.pane}`;
}

function paneTooltip(pane: PaneInfo): string {
  return [
    paneHeading(pane),
    pane.title && pane.title !== paneHeading(pane) ? pane.title : null,
    pane.status?.msg,
    pane.env,
    pane.keep_alive ? "保活" : null,
    pane.cwd,
  ]
    .filter(Boolean)
    .join(" · ");
}

function statusClass(pane: PaneInfo): string {
  if (pane.ended) {
    return pane.exit_code !== undefined && pane.exit_code !== 0 ? "error" : "ended";
  }
  const st = pane.status?.state;
  if (st === "blocked") return "blocked";
  if (st === "error") return "error";
  if (st === "working") return "working";
  if (st === "done") return "done";
  return "idle";
}

/** 与桌面 `agent_state_dot_color` 对齐：仅在运行/阻塞/已完成/错误时显示状态圆点，`idle`/`ended` 不显示。 */
function agentDotClass(pane: PaneInfo): string | null {
  const st = statusClass(pane);
  return st === "working" || st === "blocked" || st === "done" || st === "error" ? st : null;
}

function canQuickApprove(pane: PaneInfo): boolean {
  return (
    pane.status?.state === "blocked" &&
    !pane.locked &&
    !pane.ended &&
    (!pane.status.kind || pane.status.kind === "permission")
  );
}

export function App() {
  const [me, setMe] = useState<MeResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [password, setPassword] = useState("");
  const [loginError, setLoginError] = useState<string | null>(null);

  const [catalog, setCatalog] = useState<ThemesCatalog | null>(null);
  const [systemDark, setSystemDark] = useState<boolean>(() =>
    window.matchMedia?.("(prefers-color-scheme: dark)").matches ?? true,
  );
  // 与桌面版统一：未手动指定主题时默认跟随系统深浅色（"auto"）
  const [themePref, setThemePref] = useState<string>(() => {
    return localStorage.getItem(THEME_STORAGE_KEY) || "auto";
  });

  const [backendConnected, setBackendConnected] = useState(false);
  const [panes, setPanes] = useState<PaneInfo[]>([]);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [splitSecondId, setSplitSecondId] = useState<number | null>(null);
  const [splitDirection, setSplitDirection] = useState<SplitDirection>("h");
  const [focusedPaneId, setFocusedPaneId] = useState<number | null>(null);
  const [zoomed, setZoomed] = useState(false);

  // 与桌面版 AgentPanelUi::default() 统一：默认收起边栏，默认宽度 260px，支持拖拽调宽与双击重置
  const [sidebarOpen, setSidebarOpen] = useState<boolean>(() => {
    if (window.innerWidth <= 860) return false;
    return localStorage.getItem(SIDEBAR_STORAGE_KEY) === "1";
  });
  const [sidebarWidth, setSidebarWidth] = useState<number>(() => {
    const saved = Number(localStorage.getItem(SIDEBAR_WIDTH_STORAGE_KEY));
    if (Number.isFinite(saved) && saved >= MIN_SIDEBAR_WIDTH && saved <= MAX_SIDEBAR_WIDTH) {
      return Math.round(saved);
    }
    return DEFAULT_SIDEBAR_WIDTH;
  });
  const [resizingSidebar, setResizingSidebar] = useState(false);
  const resizeCleanupRef = useRef<(() => void) | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [themeMenuOpen, setThemeMenuOpen] = useState(false);
  const [agentMenuOpen, setAgentMenuOpen] = useState(false);
  const [gridMenuOpen, setGridMenuOpen] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [renamingId, setRenamingId] = useState<number | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const renameInputRef = useRef<HTMLInputElement>(null);
  const renamingIdRef = useRef<number | null>(null);
  renamingIdRef.current = renamingId;

  const isDaemon = me?.mode === "daemon";
  const desktopDefaults = me?.defaults ?? DEFAULT_DESKTOP_OPTIONS;

  const selectThemePref = (next: string) => {
    setThemePref(next);
    if (next === "auto") {
      localStorage.removeItem(THEME_STORAGE_KEY);
    } else {
      localStorage.setItem(THEME_STORAGE_KEY, next);
    }
  };

  const toggleSidebar = () => {
    setSidebarOpen((prev) => {
      const next = !prev;
      if (window.innerWidth > 860) {
        localStorage.setItem(SIDEBAR_STORAGE_KEY, next ? "1" : "0");
      }
      return next;
    });
  };

  const startSidebarResize = (e: MouseEvent) => {
    if (window.innerWidth <= 860) return;
    e.preventDefault();
    resizeCleanupRef.current?.();
    const startX = e.clientX;
    const startW = sidebarWidth;
    let latestW = startW;
    setResizingSidebar(true);
    const onMove = (ev: MouseEvent) => {
      latestW = Math.round(
        Math.min(MAX_SIDEBAR_WIDTH, Math.max(MIN_SIDEBAR_WIDTH, startW + (ev.clientX - startX))),
      );
      setSidebarWidth(latestW);
    };
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
      if (resizeCleanupRef.current === cleanup) {
        resizeCleanupRef.current = null;
      }
    };
    const onUp = () => {
      setResizingSidebar(false);
      localStorage.setItem(SIDEBAR_WIDTH_STORAGE_KEY, String(latestW));
      cleanup();
    };
    resizeCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  useEffect(() => {
    return () => {
      resizeCleanupRef.current?.();
    };
  }, []);

  const resetSidebarWidth = () => {
    setSidebarWidth(DEFAULT_SIDEBAR_WIDTH);
    localStorage.setItem(SIDEBAR_WIDTH_STORAGE_KEY, String(DEFAULT_SIDEBAR_WIDTH));
  };

  const autoDark =
    desktopDefaults.theme_mode === "dark"
      ? true
      : desktopDefaults.theme_mode === "light"
        ? false
        : systemDark;

  const activeTheme: ThemeSpec | null = useMemo(() => {
    if (!catalog?.themes?.length) return null;
    const resolvedId =
      themePref === "auto"
        ? autoDark
          ? desktopDefaults.dark_theme
          : desktopDefaults.light_theme
        : themePref;
    return catalog.themes.find((t) => t.id === resolvedId) ?? catalog.themes[0];
  }, [catalog, themePref, autoDark, desktopDefaults]);

  const showToast = (msg: string) => setToast(msg);

  useEffect(() => {
    if (!toast) return;
    const id = window.setTimeout(() => setToast(null), 4200);
    return () => window.clearTimeout(id);
  }, [toast]);

  useEffect(() => {
    if (renamingId === null) return;
    renameInputRef.current?.focus();
    renameInputRef.current?.select();
  }, [renamingId]);

  // 视口收窄为移动端布局时自动收起桌面边栏，避免抽屉直接盖住终端。
  useEffect(() => {
    const mq = window.matchMedia("(max-width: 860px)");
    const onChange = () => {
      if (mq.matches) setSidebarOpen(false);
    };
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  // 加载 8 套精选主题与内置 Agent 目录
  useEffect(() => {
    void fetchThemes()
      .then((c) => setCatalog(c))
      .catch(() => {});
  }, []);

  // 监听操作系统深浅色变化（主题为“跟随系统”时实时同步）
  useEffect(() => {
    const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
    if (!mq) return;
    const onChange = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  // 同步桌面端默认终端内边距 CSS 变量
  useEffect(() => {
    document.documentElement.style.setProperty(
      "--term-padding",
      `${desktopDefaults.terminal_padding}px`,
    );
  }, [desktopDefaults.terminal_padding]);

  // 应用当前主题 CSS 变量并通知后台（Mode 2031）
  useEffect(() => {
    if (!activeTheme) return;
    applyThemeCssVars(activeTheme);
    if (me?.authenticated && isDaemon) {
      void applyBackendTheme(activeTheme.id);
    }
  }, [activeTheme, me?.authenticated, isDaemon]);

  // 全局快捷键：Cmd/Ctrl+Shift+P 命令面板，Cmd/Ctrl+Shift+A 切换 Agent 边栏（对齐桌面端）
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "p") {
        e.preventDefault();
        setPaletteOpen((v) => !v);
      } else if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "a") {
        e.preventDefault();
        toggleSidebar();
      } else if (e.key === "Escape") {
        setThemeMenuOpen(false);
        setAgentMenuOpen(false);
        setGridMenuOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const loadMe = async () => {
    setLoading(true);
    try {
      const info = await fetchMe();
      setMe(info);
      setBackendConnected(info.desktop_connected);
    } catch (err) {
      setLoginError(err instanceof Error ? err.message : "无法连接到 tinc-web 网关");
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void loadMe();
  }, []);

  // 订阅 /ws/events 实时同步窗格与 Agent 状态
  useEffect(() => {
    if (!me?.authenticated) return;
    let disposed = false;
    let ws: WebSocket | null = null;
    let reconnectTimer: number | null = null;

    const connect = async () => {
      if (disposed) return;
      try {
        const ticket = await issueWsTicket();
        if (disposed) return;
        ws = new WebSocket(wsUrl(`/ws/events?ticket=${encodeURIComponent(ticket)}`));
        ws.onmessage = (ev) => {
          if (typeof ev.data !== "string") return;
          try {
            const msg = JSON.parse(ev.data) as {
              type?: string;
              connected?: boolean;
              data?: { panes?: PaneInfo[] };
            };
            if (msg.type === "desktop.state") {
              setBackendConnected(Boolean(msg.connected));
              if (!msg.connected) setPanes([]);
            } else if (msg.type === "panes.snapshot") {
              setBackendConnected(Boolean(msg.connected));
              setPanes(msg.data?.panes ?? []);
            }
          } catch {
            // ignore
          }
        };
        ws.onclose = () => {
          if (!disposed) {
            reconnectTimer = window.setTimeout(() => void connect(), 1800);
          }
        };
      } catch {
        if (!disposed) {
          reconnectTimer = window.setTimeout(() => void connect(), 2500);
        }
      }
    };

    void connect();

    return () => {
      disposed = true;
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
      try {
        ws?.close();
      } catch {
        // ignore
      }
    };
  }, [me?.authenticated]);

  // 窗格列表变化后收敛选中/分屏/焦点，避免关闭或重连后指向失效窗格。
  useEffect(() => {
    if (panes.length === 0) {
      setSelectedId(null);
      setSplitSecondId(null);
      setFocusedPaneId(null);
      setZoomed(false);
      return;
    }
    const hasPane = (id: number | null) => id !== null && panes.some((p) => p.pane === id);
    if (!hasPane(selectedId)) {
      const active = panes.find((p) => p.focused) ?? panes.find((p) => p.active) ?? panes[0];
      setSelectedId(active?.pane ?? null);
      setFocusedPaneId(active?.pane ?? null);
    }
    if (splitSecondId !== null && !hasPane(splitSecondId)) {
      setSplitSecondId(null);
      setZoomed(false);
    }
    if (focusedPaneId !== null && !hasPane(focusedPaneId)) {
      setFocusedPaneId(null);
    }
  }, [panes, selectedId, splitSecondId, focusedPaneId]);

  // 对齐桌面端 `agent_panel_entries`：普通浏览模式仅平铺展示正在运行 Agent 的窗格，保持原有顺序。
  const agentPanes = useMemo(() => panes.filter((p) => Boolean(p.agent)), [panes]);

  const primaryPane = useMemo(
    () => panes.find((p) => p.pane === selectedId) ?? null,
    [panes, selectedId],
  );

  const secondaryPane = useMemo(
    () =>
      splitSecondId !== null && splitSecondId !== selectedId
        ? panes.find((p) => p.pane === splitSecondId) ?? null
        : null,
    [panes, splitSecondId, selectedId],
  );

  const activeControlPane = useMemo(() => {
    if (focusedPaneId === secondaryPane?.pane && secondaryPane) return secondaryPane;
    return primaryPane;
  }, [focusedPaneId, primaryPane, secondaryPane]);

  const activeTabId = focusedPaneId ?? primaryPane?.pane ?? null;

  const refreshPanesNow = async () => {
    try {
      const res = await fetchPanes();
      setBackendConnected(true);
      setPanes(res.panes ?? []);
    } catch (err) {
      showToast(err instanceof Error ? err.message : "刷新失败");
    }
  };

  const handleLogin = async (e: Event) => {
    e.preventDefault();
    setLoginError(null);
    try {
      await login(password);
      setPassword("");
      await loadMe();
    } catch (err) {
      setLoginError(err instanceof Error ? err.message : "登录失败");
    }
  };

  const handleLogout = async () => {
    try {
      await logout();
      await loadMe();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "退出失败");
    }
  };

  const handleApprove = async (paneId: number, reply?: string) => {
    try {
      await approvePane(paneId, reply);
      showToast(`已向窗格 #${paneId} 发送批准`);
    } catch (err) {
      showToast(err instanceof Error ? err.message : "批准失败");
    }
  };

  const handleNewPane = async (cmd?: string) => {
    setAgentMenuOpen(false);
    try {
      const newId = await createPane(activeControlPane?.cwd || undefined, cmd);
      await refreshPanesNow();
      if (newId !== null) {
        setSelectedId(newId);
        setSplitSecondId(null);
        setZoomed(false);
        setFocusedPaneId(newId);
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : "新建窗格失败");
    }
  };

  const handleSplit = async (direction: SplitDirection) => {
    if (!activeControlPane) return;
    try {
      const newId = await splitPane(activeControlPane.pane, direction, activeControlPane.cwd || undefined);
      await refreshPanesNow();
      if (newId !== null) {
        setSplitSecondId(newId);
        setSplitDirection(direction);
        setZoomed(false);
        setFocusedPaneId(newId);
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : "分屏失败");
    }
  };

  const handleToggleLock = async (pane: PaneInfo) => {
    try {
      const locked = await togglePaneLock(pane.pane);
      showToast(locked ? `已锁定窗格 #${pane.pane}` : `已解锁窗格 #${pane.pane}`);
      await refreshPanesNow();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "切换写入锁失败");
    }
  };

  const handleRename = async (pane: PaneInfo) => {
    const next = window.prompt("重命名标签（留空恢复自动标题）：", pane.name ?? "");
    if (next === null) return;
    try {
      await renamePane(pane.pane, next);
      await refreshPanesNow();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "重命名失败");
    }
  };

  const startRename = (pane: PaneInfo) => {
    renamingIdRef.current = pane.pane;
    setRenamingId(pane.pane);
    setRenameValue(pane.name ?? "");
  };

  const cancelRename = () => {
    renamingIdRef.current = null;
    setRenamingId(null);
    setRenameValue("");
  };

  const commitRename = async (pane: PaneInfo) => {
    if (renamingIdRef.current !== pane.pane) return;
    renamingIdRef.current = null;
    setRenamingId(null);
    const next = renameValue.trim();
    if (next === (pane.name ?? "")) return;
    try {
      await renamePane(pane.pane, next);
      await refreshPanesNow();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "重命名失败");
    }
  };

  const handleClear = async (pane: PaneInfo) => {
    try {
      await clearPane(pane.pane);
    } catch (err) {
      showToast(err instanceof Error ? err.message : "清屏失败");
    }
  };

  const handleClose = async (pane: PaneInfo) => {
    try {
      await closePane(pane.pane);
      if (splitSecondId === pane.pane) {
        setSplitSecondId(null);
        setZoomed(false);
      }
      await refreshPanesNow();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "关闭窗格失败");
    }
  };

  const handleRestart = async (pane: PaneInfo) => {
    try {
      const newId = await restartPane(pane.pane);
      if (newId !== null) {
        setSelectedId((prev) => (prev === pane.pane ? newId : prev));
        setSplitSecondId((prev) => (prev === pane.pane ? newId : prev));
        setFocusedPaneId((prev) => (prev === pane.pane ? newId : prev));
      }
      await refreshPanesNow();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "重启窗格失败");
    }
  };

  const activateTab = (paneId: number) => {
    if (splitSecondId === paneId) {
      setFocusedPaneId(paneId);
      return;
    }
    if (splitSecondId !== null && splitSecondId !== selectedId) {
      if ((focusedPaneId ?? selectedId) === splitSecondId) {
        setSplitSecondId(paneId);
      } else {
        setSelectedId(paneId);
      }
      setFocusedPaneId(paneId);
      setZoomed(false);
    } else {
      setSelectedId(paneId);
      setFocusedPaneId(paneId);
    }
    void focusPane(paneId).catch(() => {});
  };

  const handleRowClick = (pane: PaneInfo, e: MouseEvent) => {
    if ((e.metaKey || e.ctrlKey || e.altKey) && selectedId !== null && selectedId !== pane.pane) {
      setSplitSecondId(pane.pane);
      setSplitDirection("h");
      setZoomed(false);
      setFocusedPaneId(pane.pane);
    } else if (splitSecondId === pane.pane) {
      setFocusedPaneId(pane.pane);
    } else {
      setSelectedId(pane.pane);
      setFocusedPaneId(pane.pane);
    }
    if (window.innerWidth <= 860) setSidebarOpen(false);
    void focusPane(pane.pane).catch(() => {});
  };

  const paletteItems: PaletteItem[] = useMemo(() => {
    const items: PaletteItem[] = [];

    for (const p of panes) {
      items.push({
        id: `pane-${p.pane}`,
        group: "窗格",
        title: paneHeading(p),
        subtitle: p.agent || p.env || p.cwd,
        run: () => {
          setSelectedId(p.pane);
          setFocusedPaneId(p.pane);
          void focusPane(p.pane).catch(() => {});
        },
      });
    }

    items.push({
      id: "act-new",
      group: "操作",
      title: "新建终端会话",
      run: () => void handleNewPane(),
    });

    if (me?.access_url) {
      const targetUrl = me.access_url;
      items.push({
        id: "act-copy-url",
        group: "操作",
        title: "复制服务访问地址",
        subtitle: targetUrl,
        run: () => {
          void navigator.clipboard
            ?.writeText(targetUrl)
            .then(() => showToast(`已复制访问地址：${targetUrl}`))
            .catch(() => showToast(`访问地址：${targetUrl}`));
        },
      });
    }

    if (activeControlPane) {
      items.push(
        {
          id: "act-split",
          group: "操作",
          title: "左右分屏新建终端",
          run: () => void handleSplit("h"),
        },
        {
          id: "act-rename",
          group: "操作",
          title: `重命名当前窗格 (#${activeControlPane.pane})`,
          run: () => void handleRename(activeControlPane),
        },
        {
          id: "act-clear",
          group: "操作",
          title: `清空当前窗格 (#${activeControlPane.pane})`,
          run: () => void handleClear(activeControlPane),
        },
      );
      if (isDaemon) {
        items.push({
          id: "act-lock",
          group: "操作",
          title: activeControlPane.locked ? "解锁当前窗格写入" : "锁定当前窗格写入",
          run: () => void handleToggleLock(activeControlPane),
        });
      }
    }

    for (const ag of catalog?.agents ?? []) {
      items.push({
        id: `agent-${ag.cmd}`,
        group: "启动 Agent",
        title: ag.name,
        subtitle: ag.cmd,
        run: () => void handleNewPane(ag.cmd),
      });
    }

    items.push({
      id: "theme-auto",
      group: "主题",
      title: "跟随系统 (Auto)",
      subtitle: autoDark ? "当前：深色" : "当前：浅色",
      shortcut: themePref === "auto" ? "当前" : undefined,
      run: () => selectThemePref("auto"),
    });

    for (const t of catalog?.themes ?? []) {
      items.push({
        id: `theme-${t.id}`,
        group: "主题",
        title: `${t.name_zh} (${t.name_en})`,
        subtitle: t.dark ? "深色" : "浅色",
        shortcut: themePref !== "auto" && t.id === activeTheme?.id ? "当前" : undefined,
        run: () => selectThemePref(t.id),
      });
    }

    return items;
  }, [panes, activeControlPane, catalog, activeTheme, themePref, autoDark, isDaemon, me?.access_url]);

  if (loading) {
    return (
      <div class="login-wrap">
        <p>正在连接 Tinc Web…</p>
      </div>
    );
  }

  if (!me?.authenticated) {
    return (
      <div class="login-wrap">
        <form class="login-card" onSubmit={handleLogin}>
          <h1>Tinc Web</h1>
          <p>
            {isDaemon ? "Headless 保活终端网关" : "桌面伴生远程控制台"}（v{me?.version ?? "0.0.0"}）
          </p>
          <input
            class="quick-input"
            type="password"
            placeholder="请输入访问密码"
            value={password}
            autoFocus
            onInput={(e) => setPassword((e.currentTarget as HTMLInputElement).value)}
          />
          {loginError && <div class="login-error">{loginError}</div>}
          <button
            type="submit"
            class="btn btn-primary"
            style={{ justifyContent: "center", height: "34px" }}
          >
            登录
          </button>
        </form>
      </div>
    );
  }

  const visiblePanes = [primaryPane, secondaryPane].filter((p): p is PaneInfo => p !== null);

  const renderPaneCard = (pane: PaneInfo, hidden: boolean) => {
    const focused = (focusedPaneId ?? primaryPane?.pane) === pane.pane;
    const envColor = envAccentColor(pane.env, activeTheme, catalog);
    const cardStyle = envColor
      ? { borderColor: hexToRgba(envColor, focused ? 0.55 : 0.3) }
      : undefined;
    return (
      <section
        key={pane.pane}
        class={`pane-card ${focused ? "focused" : ""} ${pane.locked ? "locked" : ""} ${hidden ? "hidden" : ""}`}
        style={cardStyle}
        title={paneTooltip(pane)}
      >
        <TerminalView
          pane={pane}
          theme={activeTheme}
          defaults={desktopDefaults}
          focused={focused}
          isDaemon={Boolean(isDaemon)}
          onFocus={() => setFocusedPaneId(pane.pane)}
          onError={showToast}
          onApprove={(id, reply) => void handleApprove(id, reply)}
          onSplitRight={() => void handleSplit("h")}
          onSplitDown={() => void handleSplit("v")}
          onZoom={() => setZoomed((z) => !z)}
          canZoom={secondaryPane !== null}
          zoomed={zoomed}
          onClose={() => void handleClose(pane)}
          canClose={panes.length > 1}
          onToggleLock={() => void handleToggleLock(pane)}
          onRestart={() => void handleRestart(pane)}
        />
      </section>
    );
  };

  return (
    <div class="shell">
      <header class="topbar">
        <button
          type="button"
          class={`icon-btn ${sidebarOpen ? "open" : ""}`}
          title={sidebarOpen ? "隐藏边栏 (⇧⌘A)" : "显示边栏 (⇧⌘A)"}
          aria-label={sidebarOpen ? "隐藏边栏" : "显示边栏"}
          onClick={toggleSidebar}
        >
          <PanelLeftIcon size={15} />
        </button>

        <div class="tab-area">
          <div class="tab-track" role="tablist">
            {panes.length === 0 && <span class="tab-empty">Tinc</span>}
            {panes.map((pane) => {
              const active = pane.pane === activeTabId;
              const envColor = envAccentColor(pane.env, activeTheme, catalog);
              const tabStyle = envColor
                ? {
                    background: hexToRgba(envColor, active ? 0.25 : 0.15),
                    ...(active ? { borderColor: hexToRgba(envColor, 0.55) } : {}),
                  }
                : undefined;
              return (
                <div
                  key={pane.pane}
                  role="tab"
                  aria-selected={active}
                  class={`tab-pill ${active ? "active" : ""} ${pane.ended ? "ended" : ""}`}
                  style={tabStyle}
                  title={paneTooltip(pane)}
                  onClick={() => activateTab(pane.pane)}
                  onDblClick={(e) => {
                    e.stopPropagation();
                    startRename(pane);
                  }}
                  onAuxClick={(e) => {
                    if (e.button === 1) {
                      e.preventDefault();
                      void handleClose(pane);
                    }
                  }}
                >
                  <AgentIcon agent={pane.agent} className="tab-agent-icon" />
                  {renamingId === pane.pane ? (
                    <input
                      ref={renameInputRef}
                      class="tab-rename-input"
                      type="text"
                      value={renameValue}
                      placeholder={paneHeading(pane)}
                      onClick={(e) => e.stopPropagation()}
                      onDblClick={(e) => e.stopPropagation()}
                      onInput={(e) => setRenameValue((e.currentTarget as HTMLInputElement).value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          e.stopPropagation();
                          void commitRename(pane);
                        } else if (e.key === "Escape") {
                          e.preventDefault();
                          e.stopPropagation();
                          cancelRename();
                        }
                      }}
                      onBlur={() => void commitRename(pane)}
                    />
                  ) : (
                    <span class="tab-title">{paneHeading(pane)}</span>
                  )}
                  {pane.locked && <LockIcon size={11} className="tab-lock" />}
                  <span class={`status-dot ${statusClass(pane)}`} />
                  {renamingId !== pane.pane && (
                    <button
                      type="button"
                      class="tab-close"
                      title="关闭窗格"
                      onClick={(e) => {
                        e.stopPropagation();
                        void handleClose(pane);
                      }}
                    >
                      <CloseIcon size={10} />
                    </button>
                  )}
                </div>
              );
            })}
          </div>
          <button
            type="button"
            class="icon-btn tab-new"
            title="新建终端会话"
            aria-label="新建终端会话"
            disabled={!backendConnected}
            onClick={() => void handleNewPane()}
          >
            <PlusIcon size={15} />
          </button>
        </div>

        <div class="spacer" />

        <div class="topbar-actions">
          <div class="popover-anchor">
            <button
              type="button"
              class={`icon-btn ${gridMenuOpen ? "open" : ""}`}
              title="全部窗格"
              aria-label="全部窗格"
              onClick={() => {
                setGridMenuOpen((v) => !v);
                setAgentMenuOpen(false);
                setThemeMenuOpen(false);
              }}
            >
              <GridIcon size={15} />
            </button>
            {gridMenuOpen && (
              <div class="popover-menu pane-grid-menu">
                {panes.length === 0 ? (
                  <div class="grid-empty">暂无窗格</div>
                ) : (
                  <div class="pane-grid-cells">
                    {panes.map((pane) => {
                      const active = pane.pane === activeTabId;
                      const envColor = envAccentColor(pane.env, activeTheme, catalog);
                      const cellStyle = envColor
                        ? {
                            background: hexToRgba(envColor, active ? 0.25 : 0.15),
                            borderColor: active ? hexToRgba(envColor, 0.55) : "transparent",
                          }
                        : undefined;
                      return (
                        <div
                          key={pane.pane}
                          class={`grid-cell ${active ? "active" : ""}`}
                          style={cellStyle}
                          title={paneTooltip(pane)}
                          onClick={() => {
                            setGridMenuOpen(false);
                            activateTab(pane.pane);
                          }}
                        >
                          <AgentIcon agent={pane.agent} className="grid-agent-icon" />
                          <span class="grid-title">{paneHeading(pane)}</span>
                          {pane.keep_alive && <span class="grid-keepalive">保活</span>}
                          {canQuickApprove(pane) && (
                            <button
                              type="button"
                              class="grid-approve"
                              title="批准"
                              onClick={(e) => {
                                e.stopPropagation();
                                void handleApprove(pane.pane, "y");
                              }}
                            >
                              <CheckIcon size={11} />
                            </button>
                          )}
                          <span class={`status-dot ${statusClass(pane)}`} />
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            )}
          </div>

          <div class="popover-anchor">
            <button
              type="button"
              class={`icon-btn ${agentMenuOpen ? "open" : ""}`}
              title="新建 Agent"
              aria-label="新建 Agent"
              disabled={!backendConnected}
              onClick={() => {
                setAgentMenuOpen((v) => !v);
                setThemeMenuOpen(false);
                setGridMenuOpen(false);
              }}
            >
              <SparkleIcon size={15} />
            </button>
            {agentMenuOpen && (
              <div class="popover-menu">
                {(catalog?.agents ?? []).map((ag) => (
                  <button
                    key={ag.cmd}
                    type="button"
                    class="menu-row"
                    onClick={() => void handleNewPane(ag.cmd)}
                  >
                    <AgentIcon agent={ag.name} className="menu-agent-icon" />
                    <span class="menu-title">{ag.name}</span>
                    <span class="menu-sub">{ag.cmd}</span>
                  </button>
                ))}
              </div>
            )}
          </div>

          <div class="popover-anchor">
            <button
              type="button"
              class={`icon-btn ${themeMenuOpen ? "open" : ""}`}
              title="切换主题"
              aria-label="切换主题"
              onClick={() => {
                setThemeMenuOpen((v) => !v);
                setAgentMenuOpen(false);
                setGridMenuOpen(false);
              }}
            >
              <ThemeIcon size={15} />
            </button>
            {themeMenuOpen && (
              <div class="popover-menu theme-menu">
                <button
                  type="button"
                  class={`menu-row theme-row ${themePref === "auto" ? "active" : ""}`}
                  onClick={() => {
                    selectThemePref("auto");
                    setThemeMenuOpen(false);
                  }}
                >
                  <span class="theme-swatch theme-swatch-auto" />
                  <span class="menu-title">跟随系统</span>
                  <span class="menu-sub">{autoDark ? "深色" : "浅色"}</span>
                </button>
                <div class="menu-divider" />
                {(catalog?.themes ?? []).map((t) => (
                  <button
                    key={t.id}
                    type="button"
                    class={`menu-row theme-row ${themePref !== "auto" && t.id === activeTheme?.id ? "active" : ""}`}
                    onClick={() => {
                      selectThemePref(t.id);
                      setThemeMenuOpen(false);
                    }}
                  >
                    <span class="theme-swatch" style={{ background: t.frame }}>
                      <span style={{ background: t.card }} />
                      <span style={{ background: t.accent }} />
                    </span>
                    <span class="menu-title">{t.name_zh}</span>
                    <span class="menu-sub">{t.dark ? "深色" : "浅色"}</span>
                  </button>
                ))}
              </div>
            )}
          </div>

          <span
            class={`conn-dot ${backendConnected ? "ok" : ""}`}
            style={me.access_url ? { cursor: "pointer" } : undefined}
            title={[
              backendConnected
                ? `${isDaemon ? "tinc-pty 已就绪" : "桌面已连接"} · ${panes.length} 个窗格`
                : isDaemon
                  ? "tinc-pty 未连接"
                  : "等待桌面 Tinc",
              me.access_url ? `访问地址：${me.access_url}（点击复制）` : null,
            ]
              .filter(Boolean)
              .join("\n")}
            onClick={() => {
              if (!me.access_url) return;
              const url = me.access_url;
              void navigator.clipboard
                ?.writeText(url)
                .then(() => showToast(`已复制访问地址：${url}`))
                .catch(() => showToast(`访问地址：${url}`));
            }}
          />

          {me.auth === "password" && (
            <button
              type="button"
              class="icon-btn"
              title="退出登录"
              aria-label="退出登录"
              onClick={() => void handleLogout()}
            >
              <LogoutIcon size={15} />
            </button>
          )}
        </div>
      </header>

      {(agentMenuOpen || themeMenuOpen || gridMenuOpen) && (
        <div
          class="menu-backdrop"
          onClick={() => {
            setAgentMenuOpen(false);
            setThemeMenuOpen(false);
            setGridMenuOpen(false);
          }}
        />
      )}

      <div class="workspace">
        <div
          class={`drawer-backdrop ${sidebarOpen ? "open" : ""}`}
          onClick={() => setSidebarOpen(false)}
        />

        <aside
          class={`sidebar ${sidebarOpen ? "open" : ""} ${resizingSidebar ? "resizing" : ""}`}
          style={{ "--sidebar-w": `${sidebarWidth}px` } as Record<string, string>}
          aria-label="Agent 面板"
        >
          <div class="pane-list">
            {agentPanes.length === 0 ? (
              <div class="sidebar-empty">
                {backendConnected
                  ? "暂无运行中的 Agent"
                  : isDaemon
                    ? "tinc-pty 守护进程未连接"
                    : "请在本机启动 Tinc 桌面端"}
              </div>
            ) : (
              agentPanes.map((pane) => {
                const dot = agentDotClass(pane);
                const progress = pane.status?.progress;
                const active = pane.pane === activeTabId;
                const envColor = envAccentColor(pane.env, activeTheme, catalog);
                const rowStyle = envColor
                  ? ({
                      "--row-env-tint": hexToRgba(envColor, active ? 0.25 : 0.15),
                    } as Record<string, string>)
                  : undefined;

                return (
                  <div
                    key={pane.pane}
                    class={`pane-row ${active ? "active" : ""} ${pane.ended ? "ended" : ""} ${envColor ? "has-env" : ""}`}
                    style={rowStyle}
                    title={paneTooltip(pane)}
                    onClick={(e) => handleRowClick(pane, e)}
                  >
                    <AgentIcon agent={pane.agent} className="row-agent-icon" />
                    <span class="pane-title">{agentPaneHeading(pane)}</span>
                    {dot && (
                      <span
                        class={`status-dot ${dot}`}
                        title={pane.status?.state ?? (pane.ended ? "ended" : "idle")}
                      />
                    )}
                    {canQuickApprove(pane) && (
                      <button
                        type="button"
                        class="row-approve"
                        title="批准"
                        onClick={(e) => {
                          e.stopPropagation();
                          void handleApprove(pane.pane, "y");
                        }}
                      >
                        <CheckIcon size={11} />
                      </button>
                    )}
                    {!pane.ended &&
                      typeof progress === "number" &&
                      progress >= 0 &&
                      progress <= 100 && (
                        <div class="row-progress">
                          <div class="row-progress-fill" style={{ width: `${progress}%` }} />
                        </div>
                      )}
                  </div>
                );
              })
            )}
          </div>
          <div
            class="sidebar-resizer"
            title="拖拽调整宽度，双击恢复默认"
            onMouseDown={startSidebarResize}
            onDblClick={resetSidebarWidth}
          />
        </aside>

        <main class="main-area">
          {visiblePanes.length > 0 ? (
            <div
              class={`pane-grid ${
                visiblePanes.length > 1 && !zoomed
                  ? splitDirection === "v"
                    ? "split-v"
                    : "split-h"
                  : "single"
              }`}
            >
              {visiblePanes.map((pane) =>
                renderPaneCard(pane, zoomed && pane.pane !== activeControlPane?.pane),
              )}
            </div>
          ) : (
            <div class="empty-state">
              <div class="empty-title">
                {backendConnected
                  ? isDaemon
                    ? "Tinc Headless 保活终端已就绪"
                    : "请选择左侧窗格"
                  : "等待连接到本机 Tinc 桌面端"}
              </div>
              <div class="empty-sub">
                {backendConnected && isDaemon
                  ? "刷新浏览器或断开网络不会中断终端进程；可按顶栏 + 新建会话。"
                  : backendConnected
                    ? "点击左侧任意终端或 AI Agent 窗格即可实时查看输出并远程交互。"
                    : "启动桌面版 Tinc 后，此页面会自动同步所有窗格；也可使用 `tinc web --mode daemon` 独立运行。"}
              </div>
              {backendConnected && (
                <div class="welcome-actions">
                  <button
                    type="button"
                    class="btn btn-primary"
                    onClick={() => void handleNewPane()}
                  >
                    + 新建登录 Shell
                  </button>
                  {(catalog?.agents ?? []).slice(0, 4).map((ag) => (
                    <button
                      key={ag.cmd}
                      type="button"
                      class="btn"
                      onClick={() => void handleNewPane(ag.cmd)}
                    >
                      启动 {ag.name}
                    </button>
                  ))}
                </div>
              )}
            </div>
          )}
        </main>
      </div>

      <CommandPalette
        open={paletteOpen}
        items={paletteItems}
        onClose={() => setPaletteOpen(false)}
      />

      {toast && (
        <div
          class={`toast ${/失败|错误|无法|未就绪|未连接|不存在|拒绝|无效/.test(toast) ? "error" : ""}`}
          role="status"
        >
          <span class="toast-icon">
            {/失败|错误|无法|未就绪|未连接|不存在|拒绝|无效/.test(toast) ? (
              <CloseIcon size={13} />
            ) : (
              <CheckIcon size={13} />
            )}
          </span>
          <span class="toast-text">{toast}</span>
          <button
            type="button"
            class="toast-close"
            title="关闭"
            aria-label="关闭"
            onClick={() => setToast(null)}
          >
            <CloseIcon size={11} />
          </button>
        </div>
      )}
    </div>
  );
}
