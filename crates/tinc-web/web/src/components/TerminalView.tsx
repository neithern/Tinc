import { useEffect, useRef, useState } from "preact/hooks";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import "@xterm/xterm/css/xterm.css";

import { fetchPaneBlocks, issueWsTicket, wsUrl } from "../api";
import { envAccentColor, hexToRgba } from "../theme";
import type { CommandBlockInfo, PaneInfo, ThemeSpec, ThemesCatalog } from "../types";

interface Props {
  pane: PaneInfo;
  theme: ThemeSpec | null;
  catalog: ThemesCatalog | null;
  focused: boolean;
  isDaemon: boolean;
  onFocus: () => void;
  onError: (msg: string) => void;
  onApprove: (paneId: number, reply?: string) => void;
}

function buildXtermTheme(theme: ThemeSpec | null) {
  if (!theme) {
    return {
      background: "#1b1e24",
      foreground: "#d4d8df",
      cursor: "#78aef2",
      selectionBackground: "rgba(44, 68, 104, 0.72)",
    };
  }
  const a = theme.ansi;
  return {
    background: theme.card,
    foreground: theme.text,
    cursor: theme.accent,
    cursorAccent: theme.card,
    selectionBackground: hexToRgba(theme.selection, 0.72),
    black: a[0],
    red: a[1],
    green: a[2],
    yellow: a[3],
    blue: a[4],
    magenta: a[5],
    cyan: a[6],
    white: a[7],
    brightBlack: a[8],
    brightRed: a[9],
    brightGreen: a[10],
    brightYellow: a[11],
    brightBlue: a[12],
    brightMagenta: a[13],
    brightCyan: a[14],
    brightWhite: a[15],
  };
}

export function TerminalView({
  pane,
  theme,
  catalog,
  focused,
  isDaemon,
  onFocus,
  onError,
  onApprove,
}: Props) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const isBinaryRef = useRef(false);

  const [commandInput, setCommandInput] = useState("");
  const [streamReady, setStreamReady] = useState(false);
  const [blocksOpen, setBlocksOpen] = useState(false);
  const [blocks, setBlocks] = useState<CommandBlockInfo[]>([]);

  useEffect(() => {
    const el = hostRef.current;
    if (!el) return;

    let disposed = false;
    let reconnectTimer: number | null = null;
    let ws: WebSocket | null = null;

    const term = new Terminal({
      cursorBlink: isDaemon,
      fontSize: window.innerWidth <= 768 ? 12 : 13,
      lineHeight: 1.25,
      fontFamily: "var(--font-mono)",
      scrollback: 2500,
      allowProposedApi: true,
      theme: buildXtermTheme(theme),
    });
    const fit = new FitAddon();
    const unicode11 = new Unicode11Addon();
    term.loadAddon(fit);
    term.loadAddon(unicode11);
    term.unicode.activeVersion = "11";
    term.loadAddon(new WebLinksAddon());
    term.open(el);
    fit.fit();

    termRef.current = term;
    fitRef.current = fit;

    const sendResize = () => {
      if (ws && ws.readyState === WebSocket.OPEN && isBinaryRef.current) {
        ws.send(JSON.stringify({ type: "resize", cols: term.cols, rows: term.rows }));
      }
    };

    const resizeObs = new ResizeObserver(() => {
      if (disposed || !el || el.clientWidth === 0) return;
      try {
        fit.fit();
        sendResize();
      } catch {
        // ignore resize race
      }
    });
    resizeObs.observe(el);

    const dataSub = term.onData((data) => {
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(new TextEncoder().encode(data));
      }
    });

    const connect = async () => {
      if (disposed) return;
      try {
        const ticket = await issueWsTicket();
        if (disposed) return;
        ws = new WebSocket(wsUrl(`/ws/pane/${pane.pane}?ticket=${encodeURIComponent(ticket)}`));
        ws.binaryType = "arraybuffer";
        wsRef.current = ws;
        isBinaryRef.current = isDaemon;

        ws.onopen = () => {
          if (!disposed) {
            setStreamReady(true);
            try {
              fit.fit();
              sendResize();
            } catch {
              // ignore
            }
          }
        };

        ws.onmessage = (ev) => {
          if (ev.data instanceof ArrayBuffer) {
            isBinaryRef.current = true;
            term.write(new Uint8Array(ev.data));
            return;
          }
          if (typeof ev.data !== "string") return;
          try {
            const msg = JSON.parse(ev.data) as {
              type?: string;
              stream?: string;
              text?: string;
              error?: string;
            };
            if (msg.type === "pane.ready") {
              isBinaryRef.current = msg.stream === "binary";
              sendResize();
            } else if (msg.type === "pane.screen" && typeof msg.text === "string") {
              const normalized = msg.text.replace(/\r?\n/g, "\r\n");
              const buf = term.buffer.active;
              const prevY = buf.viewportY;
              const wasAtBottom = buf.viewportY >= buf.baseY;
              term.reset();
              term.write(normalized, () => {
                if (!wasAtBottom) {
                  term.scrollToLine(prevY);
                }
              });
            } else if (msg.type === "pane.error" && msg.error) {
              onError(msg.error);
            }
          } catch {
            // ignore malformed frame
          }
        };

        ws.onclose = () => {
          if (!disposed) {
            setStreamReady(false);
            reconnectTimer = window.setTimeout(() => void connect(), 1500);
          }
        };
      } catch (err) {
        if (!disposed) {
          setStreamReady(false);
          onError(err instanceof Error ? err.message : "连接窗格失败");
          reconnectTimer = window.setTimeout(() => void connect(), 2500);
        }
      }
    };

    void connect();

    return () => {
      disposed = true;
      setStreamReady(false);
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
      dataSub.dispose();
      resizeObs.disconnect();
      try {
        ws?.close();
      } catch {
        // ignore
      }
      if (wsRef.current === ws) wsRef.current = null;
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
    };
  }, [pane.pane, isDaemon]);

  useEffect(() => {
    if (!termRef.current) return;
    termRef.current.options.theme = buildXtermTheme(theme);
  }, [theme]);

  useEffect(() => {
    setBlocks([]);
  }, [pane.pane]);

  useEffect(() => {
    if (!blocksOpen) return;
    let active = true;
    const load = () => {
      void fetchPaneBlocks(pane.pane)
        .then((list) => {
          if (active) setBlocks(list.reverse());
        })
        .catch(() => {});
    };
    load();
    const timer = window.setInterval(load, 2500);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [blocksOpen, pane.pane]);

  const sendRaw = (text: string, enter = false) => {
    const ws = wsRef.current;
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      onError("窗格连接尚未就绪");
      return;
    }
    ws.send(JSON.stringify({ type: "input", text, paste: false, enter }));
    termRef.current?.focus();
  };

  const handleSubmitLine = (e: Event) => {
    e.preventDefault();
    const text = commandInput;
    setCommandInput("");
    sendRaw(text, true);
  };

  const isBlocked = pane.status?.state === "blocked";
  const envColor = envAccentColor(pane.env, theme, catalog);
  const frameBorderStyle = envColor
    ? {
        borderColor: hexToRgba(envColor, focused ? 0.55 : 0.30),
        boxShadow: `inset 0 0 0 1px ${hexToRgba(envColor, focused ? 0.55 : 0.30)}`,
      }
    : undefined;

  return (
    <div class="term-pane-shell" onMouseDown={onFocus}>
      <div class="term-stage" style={frameBorderStyle}>
        {pane.env && (
          <div
            class="env-ribbon"
            style={
              envColor
                ? {
                    background: hexToRgba(envColor, 0.2),
                    borderColor: hexToRgba(envColor, 0.5),
                    color: envColor,
                  }
                : undefined
            }
          >
            {pane.env}
            {pane.keep_alive ? " · 保活" : ""}
          </div>
        )}
        <div class="term-host" ref={hostRef} />
      </div>

      {blocksOpen && (
        <div class="blocks-bar">
          <div class="blocks-header">
            <span>OSC 133 命令块（最近 {blocks.length} 条）</span>
            <button type="button" class="btn-tiny" onClick={() => setBlocksOpen(false)}>
              收起
            </button>
          </div>
          {blocks.length === 0 ? (
            <div class="blocks-empty">暂无已捕获的 OSC 133 命令块</div>
          ) : (
            <div class="blocks-list">
              {blocks.map((b) => (
                <div key={b.id} class="block-item">
                  <span
                    class={`block-exit ${
                      b.running ? "running" : b.exit === 0 ? "ok" : "fail"
                    }`}
                  >
                    {b.running ? "…" : b.exit ?? 0}
                  </span>
                  <span class="block-cmd" title={b.cmd}>
                    {b.cmd || "(空命令)"}
                  </span>
                  {typeof b.duration_ms === "number" && (
                    <span class="block-dur">
                      {b.duration_ms < 1000
                        ? `${b.duration_ms}ms`
                        : `${(b.duration_ms / 1000).toFixed(1)}s`}
                    </span>
                  )}
                  <button
                    type="button"
                    class="btn-tiny"
                    onClick={() => sendRaw(b.cmd, true)}
                    disabled={!b.cmd || pane.locked || pane.ended}
                  >
                    重跑
                  </button>
                  <button
                    type="button"
                    class="btn-tiny"
                    onClick={() => void navigator.clipboard?.writeText(b.cmd)}
                    disabled={!b.cmd}
                  >
                    复制
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {focused && (
        <div class="quick-bar">
          <div class="quick-keys">
            {isBlocked && (
              <button
                type="button"
                class="key-chip warn"
                onClick={() => onApprove(pane.pane, "y")}
                disabled={pane.locked || pane.ended}
              >
                ✓ 批准 (y⏎)
              </button>
            )}
            <button type="button" class="key-chip" onClick={() => sendRaw("\x1b")} disabled={!streamReady}>
              Esc
            </button>
            <button type="button" class="key-chip" onClick={() => sendRaw("\t")} disabled={!streamReady}>
              Tab
            </button>
            <button type="button" class="key-chip" onClick={() => sendRaw("\x03")} disabled={!streamReady}>
              Ctrl+C
            </button>
            <button type="button" class="key-chip" onClick={() => sendRaw("\x1b[A")} disabled={!streamReady}>
              ↑
            </button>
            <button type="button" class="key-chip" onClick={() => sendRaw("\x1b[B")} disabled={!streamReady}>
              ↓
            </button>
            <button type="button" class="key-chip" onClick={() => sendRaw("?")} disabled={!streamReady}>
              ?
            </button>
            <button type="button" class="key-chip" onClick={() => sendRaw("", true)} disabled={!streamReady}>
              ⏎
            </button>
            {isDaemon && (
              <button
                type="button"
                class="key-chip"
                onClick={() => setBlocksOpen((v) => !v)}
              >
                {blocksOpen ? "隐藏命令块" : "命令块"}
              </button>
            )}
          </div>

          <form class="quick-input-row" onSubmit={handleSubmitLine}>
            <input
              class="quick-input"
              type="text"
              placeholder={
                pane.locked
                  ? "此窗格已锁定，解锁后可继续输入"
                  : isDaemon
                    ? "输入指令或回复（后台保活会话）…"
                    : "输入指令或回复，回车发送至桌面窗格…"
              }
              value={commandInput}
              disabled={pane.locked || pane.ended || !streamReady}
              onInput={(e) => setCommandInput((e.currentTarget as HTMLInputElement).value)}
            />
            <button
              type="submit"
              class="btn btn-primary"
              disabled={pane.locked || pane.ended || !streamReady}
            >
              发送
            </button>
          </form>
        </div>
      )}
    </div>
  );
}
