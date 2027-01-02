import { useEffect, useMemo, useState } from "preact/hooks";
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
  splitPane,
  togglePaneLock,
  wsUrl,
} from "./api";
import { CommandPalette, type PaletteItem } from "./components/CommandPalette";
import { TerminalView } from "./components/TerminalView";
import { applyThemeCssVars, envAccentColor, hexToRgba } from "./theme";
import type { MeResponse, PaneInfo, ThemeSpec, ThemesCatalog } from "./types";

type FilterMode = "all" | "agents" | "attention";

function paneDisplayTitle(pane: PaneInfo): string {
  return pane.title || pane.agent || pane.label || `Pane #${pane.pane}`;
}

function paneBadgeLabel(pane: PaneInfo): string {
  if (pane.agent) {
    return pane.agent.slice(0, 2).toUpperCase();
  }
  return `#${pane.pane}`;
}

function statusClass(pane: PaneInfo): string {
  if (pane.ended) return "idle";
  const st = pane.status?.state;
  if (st === "blocked") return "blocked";
  if (st === "error") return "error";
  if (st === "working") return "working";
  if (st === "done") return "done";
  return "idle";
}

function statusWeight(pane: PaneInfo): number {
  const st = pane.status?.state;
  if (st === "blocked") return 0;
  if (st === "error") return 1;
  if (st === "working") return 2;
  if (st === "done") return 3;
  return 4;
}

export function App() {
  const [me, setMe] = useState<MeResponse | null>(null);
  const [loading, setLoading] = useState(true);
  const [password, setPassword] = useState("");
  const [loginError, setLoginError] = useState<string | null>(null);

  const [catalog, setCatalog] = useState<ThemesCatalog | null>(null);
  const [themeId, setThemeId] = useState<string>(() => {
    return localStorage.getItem("tinc-web-theme-id") || "winc-night";
  });

  const [backendConnected, setBackendConnected] = useState(false);
  const [panes, setPanes] = useState<PaneInfo[]>([]);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [splitSecondId, setSplitSecondId] = useState<number | null>(null);
  const [focusedPaneId, setFocusedPaneId] = useState<number | null>(null);

  const [filter, setFilter] = useState<FilterMode>("all");
  const [query, setQuery] = useState("");
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [toast, setToast] = useState<string | null>(null);

  const isDaemon = me?.mode === "daemon";

  const activeTheme: ThemeSpec | null = useMemo(() => {
    if (!catalog?.themes?.length) return null;
    return catalog.themes.find((t) => t.id === themeId) ?? catalog.themes[0];
  }, [catalog, themeId]);

  const showToast = (msg: string) => setToast(msg);

  useEffect(() => {
    if (!toast) return;
    const id = window.setTimeout(() => setToast(null), 2600);
    return () => window.clearTimeout(id);
  }, [toast]);

  // 加载 8 套精选主题与内置 Agent 目录
  useEffect(() => {
    void fetchThemes()
      .then((c) => setCatalog(c))
      .catch(() => {});
  }, []);

  // 应用当前主题 CSS 变量并通知后台（Mode 2031）
  useEffect(() => {
    if (!activeTheme) return;
    applyThemeCssVars(activeTheme);
    localStorage.setItem("tinc-web-theme-id", activeTheme.id);
    if (me?.authenticated && isDaemon) {
      void applyBackendTheme(activeTheme.id);
    }
  }, [activeTheme, me?.authenticated, isDaemon]);

  // 全局快捷键：Cmd/Ctrl + Shift + P 呼出命令面板
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "p") {
        e.preventDefault();
        setPaletteOpen((v) => !v);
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
              const nextPanes = msg.data?.panes ?? [];
              setPanes(nextPanes);
              setSelectedId((prev) => {
                if (prev !== null && nextPanes.some((p) => p.pane === prev)) return prev;
                const active = nextPanes.find((p) => p.focused) ?? nextPanes.find((p) => p.active);
                return active?.pane ?? nextPanes[0]?.pane ?? null;
              });
              setSplitSecondId((prev) =>
                prev !== null && nextPanes.some((p) => p.pane === prev) ? prev : null,
              );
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

  const filteredPanes = useMemo(() => {
    const q = query.trim().toLowerCase();
    return [...panes]
      .filter((p) => {
        if (filter === "agents" && !p.agent) return false;
        if (filter === "attention") {
          const st = p.status?.state;
          if (st !== "blocked" && st !== "error") return false;
        }
        if (!q) return true;
        return (
          paneDisplayTitle(p).toLowerCase().includes(q) ||
          (p.agent ?? "").toLowerCase().includes(q) ||
          (p.env ?? "").toLowerCase().includes(q) ||
          (p.tag ?? "").toLowerCase().includes(q) ||
          p.cwd.toLowerCase().includes(q)
        );
      })
      .sort((a, b) => statusWeight(a) - statusWeight(b) || a.pane - b.pane);
  }, [panes, filter, query]);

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

  const blockedCount = useMemo(
    () => panes.filter((p) => p.status?.state === "blocked").length,
    [panes],
  );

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
    try {
      const newId = await createPane(activeControlPane?.cwd || undefined, cmd);
      await refreshPanesNow();
      if (newId !== null) {
        setSelectedId(newId);
        setFocusedPaneId(newId);
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : "新建窗格失败");
    }
  };

  const handleSplit = async () => {
    if (!activeControlPane) return;
    try {
      const newId = await splitPane(activeControlPane.pane, "h", activeControlPane.cwd || undefined);
      await refreshPanesNow();
      if (newId !== null) {
        setSplitSecondId(newId);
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
    const next = window.prompt("重命名标签（留空恢复自动标题）：", pane.title || pane.label);
    if (next === null) return;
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
      if (splitSecondId === pane.pane) setSplitSecondId(null);
      await refreshPanesNow();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "关闭窗格失败");
    }
  };

  const paletteItems: PaletteItem[] = useMemo(() => {
    const items: PaletteItem[] = [];

    for (const p of panes) {
      items.push({
        id: `pane-${p.pane}`,
        group: "窗格",
        title: paneDisplayTitle(p),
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

    if (activeControlPane) {
      items.push(
        {
          id: "act-split",
          group: "操作",
          title: "左右分屏新建终端",
          run: () => void handleSplit(),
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

    for (const t of catalog?.themes ?? []) {
      items.push({
        id: `theme-${t.id}`,
        group: "主题",
        title: `${t.name_zh} (${t.name_en})`,
        subtitle: t.dark ? "深色" : "浅色",
        shortcut: t.id === activeTheme?.id ? "当前" : undefined,
        run: () => setThemeId(t.id),
      });
    }

    return items;
  }, [panes, activeControlPane, catalog, activeTheme, isDaemon]);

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

  const renderPaneCard = (pane: PaneInfo, isSecond: boolean) => {
    const isFocused = (focusedPaneId ?? primaryPane?.pane) === pane.pane;
    return (
      <section key={pane.pane} class={`pane-column ${isFocused ? "focused" : ""}`}>
        <div class="pane-toolbar">
          <div class="pane-meta">
            <span class={`status-dot ${statusClass(pane)}`} />
            <span class="pane-meta-title">{paneDisplayTitle(pane)}</span>
            {pane.keep_alive && <span class="keepalive-pill">保活</span>}
            {pane.locked && <span class="lock-pill">🔒 已锁</span>}
            <span class="pane-meta-cwd">{pane.cwd}</span>
          </div>
          {isDaemon && (
            <button
              type="button"
              class="btn"
              onClick={() => void handleToggleLock(pane)}
              title="切换写入锁"
            >
              {pane.locked ? "解锁" : "锁定"}
            </button>
          )}
          {!isSecond && (
            <button type="button" class="btn" onClick={() => void handleSplit()}>
              分屏
            </button>
          )}
          {isSecond && (
            <button type="button" class="btn" onClick={() => setSplitSecondId(null)}>
              合屏
            </button>
          )}
          <button type="button" class="btn" onClick={() => void handleClear(pane)}>
            清屏
          </button>
          <button type="button" class="btn" onClick={() => void handleClose(pane)}>
            关闭
          </button>
        </div>
        <TerminalView
          pane={pane}
          theme={activeTheme}
          catalog={catalog}
          focused={isFocused}
          isDaemon={isDaemon}
          onFocus={() => setFocusedPaneId(pane.pane)}
          onError={showToast}
          onApprove={(id, reply) => void handleApprove(id, reply)}
        />
      </section>
    );
  };

  return (
    <div class="shell">
      <header class="topbar">
        <button type="button" class="btn menu-btn" onClick={() => setDrawerOpen((v) => !v)}>
          ☰ {blockedCount > 0 ? `(${blockedCount})` : ""}
        </button>

        <div class="brand">
          <span>Tinc</span>
          <span class="brand-pill">{isDaemon ? "Daemon 保活" : "Bridge 伴生"}</span>
        </div>

        <span class="conn-badge">
          <span class={`conn-dot ${backendConnected ? "ok" : ""}`} />
          {backendConnected
            ? `${isDaemon ? "tinc-pty 已就绪" : "桌面已连接"} · ${panes.length}`
            : isDaemon
              ? "tinc-pty 未连接"
              : "等待桌面 Tinc"}
        </span>

        <div class="spacer" />

        <button
          type="button"
          class="btn"
          onClick={() => setPaletteOpen(true)}
          title="命令面板 (⇧⌘P / Ctrl+Shift+P)"
        >
          ⌘P
        </button>

        <button
          type="button"
          class="btn"
          onClick={() => void handleNewPane()}
          disabled={!backendConnected}
        >
          + 新建
        </button>

        {catalog?.themes && catalog.themes.length > 0 && (
          <select
            class="theme-select"
            value={activeTheme?.id ?? themeId}
            onChange={(e) => setThemeId((e.currentTarget as HTMLSelectElement).value)}
            aria-label="切换主题"
          >
            <optgroup label="深色主题">
              {catalog.themes
                .filter((t) => t.dark)
                .map((t) => (
                  <option key={t.id} value={t.id}>
                    {t.name_zh}
                  </option>
                ))}
            </optgroup>
            <optgroup label="浅色主题">
              {catalog.themes
                .filter((t) => !t.dark)
                .map((t) => (
                  <option key={t.id} value={t.id}>
                    {t.name_zh}
                  </option>
                ))}
            </optgroup>
          </select>
        )}

        {me.auth === "password" && (
          <button type="button" class="btn" onClick={() => void handleLogout()}>
            退出
          </button>
        )}
      </header>

      <div class="workspace">
        <div
          class={`drawer-backdrop ${drawerOpen ? "open" : ""}`}
          onClick={() => setDrawerOpen(false)}
        />

        <aside class={`sidebar ${drawerOpen ? "open" : ""}`}>
          <div class="sidebar-header">
            <input
              class="search-input"
              type="search"
              placeholder="搜索窗格 / Agent / 环境…"
              value={query}
              onInput={(e) => setQuery((e.currentTarget as HTMLInputElement).value)}
            />
          </div>

          <div class="filter-tabs">
            <button
              type="button"
              class={`filter-tab ${filter === "all" ? "active" : ""}`}
              onClick={() => setFilter("all")}
            >
              全部 ({panes.length})
            </button>
            <button
              type="button"
              class={`filter-tab ${filter === "agents" ? "active" : ""}`}
              onClick={() => setFilter("agents")}
            >
              Agent
            </button>
            <button
              type="button"
              class={`filter-tab ${filter === "attention" ? "active" : ""}`}
              onClick={() => setFilter("attention")}
            >
              待处理{blockedCount > 0 ? ` (${blockedCount})` : ""}
            </button>
          </div>

          <div class="pane-list">
            {filteredPanes.length === 0 ? (
              <div class="empty-state" style={{ fontSize: "12px" }}>
                {backendConnected
                  ? "暂无窗格，点右上角「+ 新建」启动"
                  : isDaemon
                    ? "tinc-pty 守护进程未连接"
                    : "请在本机启动 Tinc 桌面端"}
              </div>
            ) : (
              filteredPanes.map((pane) => {
                const st = statusClass(pane);
                const progress = pane.status?.progress;
                const isBlocked = pane.status?.state === "blocked";
                const isSelected = pane.pane === selectedId || pane.pane === splitSecondId;
                const envColor = envAccentColor(pane.env, activeTheme, catalog);
                const rowStyle = envColor
                  ? {
                      background: hexToRgba(envColor, isSelected ? 0.25 : 0.15),
                    }
                  : undefined;

                return (
                  <div
                    key={pane.pane}
                    class={`pane-row ${isSelected ? "selected" : ""}`}
                    style={rowStyle}
                    title={
                      [
                        paneDisplayTitle(pane),
                        pane.env,
                        pane.keep_alive ? "保活" : null,
                        pane.cwd,
                      ]
                        .filter(Boolean)
                        .join(" · ")
                    }
                    onClick={(e) => {
                      if ((e.metaKey || e.ctrlKey || e.altKey) && selectedId !== null && selectedId !== pane.pane) {
                        setSplitSecondId(pane.pane);
                      } else {
                        setSelectedId(pane.pane);
                      }
                      setFocusedPaneId(pane.pane);
                      setDrawerOpen(false);
                      void focusPane(pane.pane).catch(() => {});
                    }}
                  >
                    <span class={`pane-badge ${pane.agent ? "agent" : ""}`}>
                      {paneBadgeLabel(pane)}
                    </span>
                    <div class="pane-title-wrap">
                      <span class="pane-title">
                        {pane.locked ? "🔒 " : ""}
                        {paneDisplayTitle(pane)}
                      </span>
                      <span class="pane-sub">
                        {pane.env ? `[${pane.env}] ` : ""}
                        {pane.status?.msg || pane.tag || pane.process || pane.cwd}
                      </span>
                    </div>
                    {isBlocked && !pane.locked && !pane.ended && (
                      <button
                        type="button"
                        class="btn-approve"
                        onClick={(e) => {
                          e.stopPropagation();
                          void handleApprove(pane.pane, "y");
                        }}
                      >
                        批准
                      </button>
                    )}
                    <span class={`status-dot ${st}`} title={pane.status?.state ?? "idle"} />
                    {typeof progress === "number" && progress >= 0 && progress <= 100 && (
                      <div class="row-progress">
                        <div class="row-progress-fill" style={{ width: `${progress}%` }} />
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        </aside>

        <main class={`main-area ${secondaryPane ? "split-grid" : ""}`}>
          {primaryPane ? (
            <>
              {renderPaneCard(primaryPane, false)}
              {secondaryPane && renderPaneCard(secondaryPane, true)}
            </>
          ) : (
            <div class="empty-state">
              <div style={{ fontSize: "16px", fontWeight: 600, color: "var(--text)" }}>
                {backendConnected
                  ? isDaemon
                    ? "Tinc Headless 保活终端已就绪"
                    : "请选择左侧窗格"
                  : "等待连接到本机 Tinc 桌面端"}
              </div>
              <div>
                {backendConnected && isDaemon
                  ? "刷新浏览器或断开网络不会中断终端进程；可按 ⇧⌘P 打开命令面板或直接创建会话。"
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

      {toast && <div class="toast">{toast}</div>}
    </div>
  );
}
