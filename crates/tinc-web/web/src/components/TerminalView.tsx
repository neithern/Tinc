import { useEffect, useRef, useState } from "preact/hooks";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import "@xterm/xterm/css/xterm.css";

import { issueWsTicket, wsUrl } from "../api";
import type { PaneInfo, ThemeMode } from "../types";

interface Props {
  pane: PaneInfo;
  theme: ThemeMode;
  onError: (msg: string) => void;
  onApprove: (paneId: number, reply?: string) => void;
}

function buildXtermTheme(theme: ThemeMode) {
  if (theme === "light") {
    return {
      background: "#fbfcfe",
      foreground: "#1d2433",
      cursor: "#246ce0",
      selectionBackground: "rgba(36, 108, 224, 0.2)",
    };
  }
  return {
    background: "#111318",
    foreground: "#e2e6ee",
    cursor: "#4d9cff",
    selectionBackground: "rgba(77, 156, 255, 0.28)",
  };
}

export function TerminalView({ pane, theme, onError, onApprove }: Props) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const [commandInput, setCommandInput] = useState("");
  const [streamReady, setStreamReady] = useState(false);

  useEffect(() => {
    const el = hostRef.current;
    if (!el) return;

    let disposed = false;
    let reconnectTimer: number | null = null;
    let ws: WebSocket | null = null;

    const term = new Terminal({
      cursorBlink: false,
      fontSize: window.innerWidth <= 768 ? 12 : 13,
      lineHeight: 1.25,
      fontFamily: "var(--font-mono)",
      scrollback: 2000,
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

    const resizeObs = new ResizeObserver(() => {
      if (disposed || !el || el.clientWidth === 0) return;
      try {
        fit.fit();
      } catch {
        // ignore layout race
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
        wsRef.current = ws;
        ws.onopen = () => {
          if (!disposed) setStreamReady(true);
        };
        ws.onmessage = (ev) => {
          if (typeof ev.data !== "string") return;
          try {
            const msg = JSON.parse(ev.data) as {
              type?: string;
              text?: string;
              error?: string;
            };
            if (msg.type === "pane.screen" && typeof msg.text === "string") {
              const normalized = msg.text.replace(/\r?\n/g, "\r\n");
              term.reset();
              term.write(normalized);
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
  }, [pane.pane]);

  useEffect(() => {
    if (!termRef.current) return;
    termRef.current.options.theme = buildXtermTheme(theme);
  }, [theme]);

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

  return (
    <>
      <div class="term-stage">
        <div class="term-host" ref={hostRef} />
      </div>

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
        </div>

        <form class="quick-input-row" onSubmit={handleSubmitLine}>
          <input
            class="quick-input"
            type="text"
            placeholder={
              pane.locked
                ? "此窗格已锁定（请在桌面端按 ⇧⌘L 解锁）"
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
    </>
  );
}
