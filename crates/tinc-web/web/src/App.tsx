import { useEffect, useMemo, useState } from "preact/hooks";
import {
  approvePane,
  clearPane,
  closePane,
  createPane,
  fetchMe,
  fetchPanes,
  focusPane,
  issueWsTicket,
  login,
  logout,
  splitPane,
  wsUrl,
} from "./api";
import { TerminalView } from "./components/TerminalView";
import type { MeResponse, PaneInfo, ThemeMode } from "./types";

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

  const [desktopConnected, setDesktopConnected] = useState(false);
  const [panes, setPanes] = useState<PaneInfo[]>([]);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [filter, setFilter] = useState<FilterMode>("all");
  const [query, setQuery] = useState("");
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [theme, setTheme] = useState<ThemeMode>(() => {
    const saved = localStorage.getItem("tinc-web-theme");
    return saved === "light" ? "light" : "dark";
  });

  const showToast = (msg: string) => {
    setToast(msg);
  };

  useEffect(() => {
    if (!toast) return;
    const id = window.setTimeout(() => setToast(null), 2600);
    return () => window.clearTimeout(id);
  }, [toast]);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
    localStorage.setItem("tinc-web-theme", theme);
  }, [theme]);

  const loadMe = async () => {
    setLoading(true);
    try {
      const info = await fetchMe();
      setMe(info);
      setDesktopConnected(info.desktop_connected);
    } catch (err) {
      setLoginError(err instanceof Error ? err.message : "无法连接到 tinc-web 网关");
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void loadMe();
  }, []);

  // 订阅 /ws/events 实时同步桌面窗格与 Agent 状态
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
              setDesktopConnected(Boolean(msg.connected));
              if (!msg.connected) setPanes([]);
            } else if (msg.type === "panes.snapshot") {
              setDesktopConnected(Boolean(msg.connected));
              const nextPanes = msg.data?.panes ?? [];
              setPanes(nextPanes);
              setSelectedId((prev) => {
                if (prev !== null && nextPanes.some((p) => p.pane === prev)) return prev;
                const active = nextPanes.find((p) => p.focused) ?? nextPanes.find((p) => p.active);
                return active?.pane ?? nextPanes[0]?.pane ?? null;
              });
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
          (p.tag ?? "").toLowerCase().includes(q) ||
          p.cwd.toLowerCase().includes(q)
        );
      })
      .sort((a, b) => statusWeight(a) - statusWeight(b) || a.pane - b.pane);
  }, [panes, filter, query]);

  const selectedPane = useMemo(
    () => panes.find((p) => p.pane === selectedId) ?? null,
    [panes, selectedId],
  );

  const blockedCount = useMemo(
    () => panes.filter((p) => p.status?.state === "blocked").length,
    [panes],
  );

  const refreshPanesNow = async () => {
    try {
      const res = await fetchPanes();
      setDesktopConnected(true);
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

  const handleNewPane = async () => {
    try {
      await createPane(selectedPane?.cwd || undefined);
      await refreshPanesNow();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "新建窗格失败");
    }
  };

  const handleSplit = async () => {
    if (!selectedPane) return;
    try {
      await splitPane(selectedPane.pane, "h");
      await refreshPanesNow();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "拆分窗格失败");
    }
  };

  const handleClear = async () => {
    if (!selectedPane) return;
    try {
      await clearPane(selectedPane.pane);
    } catch (err) {
      showToast(err instanceof Error ? err.message : "清屏失败");
    }
  };

  const handleClose = async () => {
    if (!selectedPane) return;
    try {
      await closePane(selectedPane.pane);
      await refreshPanesNow();
    } catch (err) {
      showToast(err instanceof Error ? err.message : "关闭窗格失败");
    }
  };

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
          <p>桌面伴生远程控制台（v{me?.version ?? "0.0.0"}）</p>
          <input
            class="quick-input"
            type="password"
            placeholder="请输入访问密码"
            value={password}
            autoFocus
            onInput={(e) => setPassword((e.currentTarget as HTMLInputElement).value)}
          />
          {loginError && <div class="login-error">{loginError}</div>}
          <button type="submit" class="btn btn-primary" style={{ justifyContent: "center", height: "34px" }}>
            登录
          </button>
        </form>
      </div>
    );
  }

  return (
    <div class="shell">
      <header class="topbar">
        <button
          type="button"
          class="btn menu-btn"
          onClick={() => setDrawerOpen((v) => !v)}
        >
          ☰ {blockedCount > 0 ? `(${blockedCount})` : ""}
        </button>

        <div class="brand">
          <span>Tinc</span>
          <span class="brand-pill">Bridge</span>
        </div>

        <span class="conn-badge">
          <span class={`conn-dot ${desktopConnected ? "ok" : ""}`} />
          {desktopConnected ? `桌面已连接 · ${panes.length}` : "等待桌面 Tinc"}
        </span>

        <div class="spacer" />

        <button type="button" class="btn" onClick={handleNewPane} disabled={!desktopConnected}>
          + 新建
        </button>
        <button
          type="button"
          class="btn"
          onClick={() => setTheme((t) => (t === "dark" ? "light" : "dark"))}
        >
          {theme === "dark" ? "浅色" : "深色"}
        </button>
        {me.auth === "password" && (
          <button type="button" class="btn" onClick={handleLogout}>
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
              placeholder="搜索窗格 / Agent / 路径…"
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
                {desktopConnected ? "没有匹配的窗格" : "请在本机启动 Tinc 桌面端"}
              </div>
            ) : (
              filteredPanes.map((pane) => {
                const st = statusClass(pane);
                const progress = pane.status?.progress;
                const isBlocked = pane.status?.state === "blocked";
                return (
                  <div
                    key={pane.pane}
                    class={`pane-row ${pane.pane === selectedId ? "selected" : ""}`}
                    onClick={() => {
                      setSelectedId(pane.pane);
                      setDrawerOpen(false);
                      void focusPane(pane.pane).catch(() => {});
                    }}
                  >
                    <span class={`pane-badge ${pane.agent ? "agent" : ""}`}>
                      {paneBadgeLabel(pane)}
                    </span>
                    <div class="pane-title-wrap">
                      <span class="pane-title">{paneDisplayTitle(pane)}</span>
                      <span class="pane-sub">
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

        <main class="main-area">
          {selectedPane ? (
            <>
              <div class="pane-toolbar">
                <div class="pane-meta">
                  <span class={`status-dot ${statusClass(selectedPane)}`} />
                  <span class="pane-meta-title">{paneDisplayTitle(selectedPane)}</span>
                  <span class="pane-meta-cwd">{selectedPane.cwd}</span>
                </div>
                <button type="button" class="btn" onClick={handleSplit}>
                  分屏
                </button>
                <button type="button" class="btn" onClick={handleClear}>
                  清屏
                </button>
                <button type="button" class="btn" onClick={handleClose}>
                  关闭
                </button>
              </div>
              <TerminalView
                pane={selectedPane}
                theme={theme}
                onError={showToast}
                onApprove={(id, reply) => void handleApprove(id, reply)}
              />
            </>
          ) : (
            <div class="empty-state">
              <div style={{ fontSize: "15px", fontWeight: 600, color: "var(--text)" }}>
                {desktopConnected ? "请选择左侧窗格" : "等待连接到本机 Tinc 桌面端"}
              </div>
              <div>
                {desktopConnected
                  ? "点击左侧任意终端或 AI Agent 窗格即可实时查看输出并远程交互。"
                  : "启动桌面版 Tinc 后，此页面会自动通过本地 IPC 同步所有窗格与 Agent 状态。"}
              </div>
            </div>
          )}
        </main>
      </div>

      {toast && <div class="toast">{toast}</div>}
    </div>
  );
}
