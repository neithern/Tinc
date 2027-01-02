import { useEffect, useRef, useState } from "preact/hooks";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import "@xterm/xterm/css/xterm.css";

import { fetchPaneBlocks, issueWsTicket, wsUrl } from "../api";
import { hexToRgba } from "../theme";
import type { CommandBlockInfo, DesktopDefaults, PaneInfo, ThemeSpec } from "../types";
import {
  CheckIcon,
  ChevronDownIcon,
  ChevronUpIcon,
  CloseIcon,
  ExpandIcon,
  ListIcon,
  LockIcon,
  SearchIcon,
  ShrinkIcon,
  SplitDownIcon,
  SplitRightIcon,
  UnlockIcon,
} from "./icons";

interface Props {
  pane: PaneInfo;
  theme: ThemeSpec | null;
  defaults: DesktopDefaults;
  focused: boolean;
  isDaemon: boolean;
  onFocus: () => void;
  onError: (msg: string) => void;
  onApprove: (paneId: number, reply?: string) => void;
  onSplitRight: () => void;
  onSplitDown: () => void;
  onZoom: () => void;
  canZoom: boolean;
  zoomed: boolean;
  onClose: () => void;
  canClose: boolean;
  onToggleLock: () => void;
  onRestart: () => void;
}

function buildXtermTheme(theme: ThemeSpec | null) {
  if (!theme) {
    const preferLight = window.matchMedia?.("(prefers-color-scheme: light)").matches;
    if (preferLight) {
      return {
        background: "#fbfbfc",
        foreground: "#24272e",
        cursor: "#2b66d2",
        selectionBackground: "#c9dcfa",
        selectionInactiveBackground: "rgba(201, 220, 250, 0.55)",
      };
    }
    return {
      background: "#1b1e24",
      foreground: "#d4d8df",
      cursor: "#78aef2",
      selectionBackground: "#2c4468",
      selectionInactiveBackground: "rgba(44, 68, 104, 0.55)",
    };
  }
  const a = theme.ansi;
  return {
    background: theme.card,
    foreground: theme.text,
    cursor: theme.accent,
    cursorAccent: theme.card,
    selectionBackground: theme.selection,
    selectionInactiveBackground: hexToRgba(theme.selection, 0.55),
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

function resolveMonoFont(): string {
  const value = getComputedStyle(document.documentElement).getPropertyValue("--font-mono").trim();
  return value || '"JetBrains Mono", "SF Mono", ui-monospace, Menlo, Consolas, monospace';
}

/** 去除 ANSI 转义序列，用于估算回退光标列宽。 */
function stripAnsi(input: string): string {
  return input.replace(/\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, "");
}

/** 估算终端单元格显示宽度（宽字符 CJK/全角记 2 列）。 */
function cellDisplayWidth(text: string): number {
  let w = 0;
  for (const ch of text) {
    const cp = ch.codePointAt(0) ?? 0;
    if (
      (cp >= 0x1100 && cp <= 0x115f) ||
      (cp >= 0x2e80 && cp <= 0xa4cf) ||
      (cp >= 0xac00 && cp <= 0xd7a3) ||
      (cp >= 0xf900 && cp <= 0xfaff) ||
      (cp >= 0xfe10 && cp <= 0xfe6f) ||
      (cp >= 0xff00 && cp <= 0xff60) ||
      (cp >= 0xffe0 && cp <= 0xffe6) ||
      (cp >= 0x1f300 && cp <= 0x1faff) ||
      (cp >= 0x20000 && cp <= 0x3fffd)
    ) {
      w += 2;
    } else if (cp >= 0x20) {
      w += 1;
    }
  }
  return w;
}

/** 将 `bridge` 抓屏快照写入 xterm 并精确还原桌面端光标位置（兼容折行与旧桌面 RPROMPT 兜底）。 */
function applyBridgeScreen(
  term: Terminal,
  msg: {
    text: string;
    cursor_row?: number;
    cursor_col?: number;
    cursor_visible?: boolean;
  },
  isDisposed: () => boolean,
): void {
  const rawLines = msg.text ? msg.text.split(/\r?\n/) : [];
  let targetLogicalRow: number | null = null;
  let targetCol: number | null = null;
  let showCursor = msg.cursor_visible !== false;

  if (typeof msg.cursor_row === "number" && typeof msg.cursor_col === "number") {
    targetLogicalRow = Math.max(0, Math.floor(msg.cursor_row));
    targetCol = Math.max(0, Math.floor(msg.cursor_col));
    while (rawLines.length <= targetLogicalRow) {
      rawLines.push("");
    }
  } else if (rawLines.length > 0) {
    // 兼容尚未重启升级的旧版桌面 IPC：末行存在右侧对齐段（如 RPROMPT 时间戳）时，避免光标停在时间戳右侧。
    const lastPlain = stripAnsi(rawLines[rawLines.length - 1]);
    const m = /^(.+?)\s{4,}(\S.{0,40})$/.exec(lastPlain);
    if (m) {
      targetLogicalRow = rawLines.length - 1;
      targetCol = cellDisplayWidth(m[1]) + 1;
      showCursor = true;
    }
  }

  const buf = term.buffer.active;
  const prevY = buf.viewportY;
  const wasAtBottom = buf.viewportY >= buf.baseY;
  const normalized = rawLines.join("\r\n");

  term.write(`\x1b[?25l\x1b[0m\x1b[?1049l\x1b[2J\x1b[3J\x1b[H${normalized}`, () => {
    if (isDisposed()) return;
    const active = term.buffer.active;
    let cursorSeq = showCursor ? "\x1b[?25h" : "";
    if (targetLogicalRow !== null && targetCol !== null) {
      const logicalStarts: number[] = [];
      for (let y = 0; y < active.length; y++) {
        const line = active.getLine(y);
        if (!line || !line.isWrapped) {
          logicalStarts.push(y);
        }
      }
      const startY =
        logicalStarts[Math.min(targetLogicalRow, Math.max(logicalStarts.length - 1, 0))] ?? 0;
      const cols = Math.max(1, term.cols);
      const rowOffset = Math.floor(targetCol / cols);
      const colOffset = targetCol % cols;
      const vpRow = startY + rowOffset - active.baseY;
      if (vpRow >= 0 && vpRow < term.rows) {
        cursorSeq = `\x1b[${vpRow + 1};${colOffset + 1}H${cursorSeq}`;
      } else {
        cursorSeq = "";
      }
    }
    if (cursorSeq) {
      term.write(cursorSeq, () => {
        if (!isDisposed() && !wasAtBottom) {
          term.scrollToLine(prevY);
        }
      });
    } else if (!wasAtBottom) {
      term.scrollToLine(prevY);
    }
  });
}

interface FindMatch {
  row: number;
  col: number;
  len: number;
}

/** 扫描 xterm 活动缓冲，返回以单元格列号计的匹配位置（与桌面查找条同款行为：区分大小写 / 正则）。 */
function findBufferMatches(
  term: Terminal,
  query: string,
  caseSensitive: boolean,
  wholeWord: boolean,
  regex: boolean,
): { matches: FindMatch[]; invalid: boolean } {
  if (!query) return { matches: [], invalid: false };
  let pattern: RegExp | null = null;
  let needle = query;
  if (regex) {
    try {
      pattern = new RegExp(query, caseSensitive ? "g" : "gi");
    } catch {
      return { matches: [], invalid: true };
    }
  } else if (!caseSensitive) {
    needle = query.toLowerCase();
  }
  const buffer = term.buffer.active;
  const matches: FindMatch[] = [];
  const MAX_MATCHES = 2000;
  const isWordChar = (ch: string | undefined) => !!ch && /[A-Za-z0-9_]/.test(ch);
  for (let row = 0; row < buffer.length; row++) {
    const line = buffer.getLine(row);
    if (!line) continue;
    let text = "";
    const colStartAt: number[] = [];
    const colEndAt: number[] = [];
    for (let col = 0; col < line.length; col++) {
      const cell = line.getCell(col);
      if (!cell) break;
      const width = cell.getWidth();
      if (width === 0) continue;
      const chars = cell.getChars() || " ";
      const cellEnd = col + Math.max(1, width) - 1;
      text += chars;
      for (let k = 0; k < chars.length; k++) {
        colStartAt.push(col);
        colEndAt.push(cellEnd);
      }
    }
    while (text.endsWith(" ")) text = text.slice(0, -1);
    if (!text) continue;
    const startCol = (index: number) =>
      colStartAt[Math.min(index, Math.max(colStartAt.length - 1, 0))] ?? index;
    const endCol = (index: number) =>
      colEndAt[Math.min(index, Math.max(colEndAt.length - 1, 0))] ?? index;
    if (pattern) {
      pattern.lastIndex = 0;
      let m: RegExpExecArray | null;
      while ((m = pattern.exec(text)) !== null) {
        if (m[0].length === 0) {
          pattern.lastIndex += 1;
          if (pattern.lastIndex > text.length) break;
          continue;
        }
        const endIndex = m.index + m[0].length;
        if (
          wholeWord &&
          (isWordChar(text[m.index - 1]) || isWordChar(text[endIndex]))
        ) {
          continue;
        }
        const col = startCol(m.index);
        matches.push({ row, col, len: endCol(endIndex - 1) - col + 1 });
        if (matches.length >= MAX_MATCHES) return { matches, invalid: false };
      }
    } else {
      const haystack = caseSensitive ? text : text.toLowerCase();
      let from = 0;
      while (from <= haystack.length) {
        const idx = haystack.indexOf(needle, from);
        if (idx < 0) break;
        const endIndex = idx + needle.length;
        if (
          wholeWord &&
          (isWordChar(text[idx - 1]) || isWordChar(text[endIndex]))
        ) {
          from = idx + Math.max(1, needle.length);
          continue;
        }
        const col = startCol(idx);
        matches.push({ row, col, len: endCol(endIndex - 1) - col + 1 });
        if (matches.length >= MAX_MATCHES) return { matches, invalid: false };
        from = idx + Math.max(1, needle.length);
      }
    }
  }
  return { matches, invalid: false };
}

export function TerminalView({
  pane,
  theme,
  defaults,
  focused,
  isDaemon,
  onFocus,
  onError,
  onApprove,
  onSplitRight,
  onSplitDown,
  onZoom,
  canZoom,
  zoomed,
  onClose,
  canClose,
  onToggleLock,
  onRestart,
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
  const [outcome, setOutcome] = useState<PaneInfo["last_block"] | null>(null);
  const lastBlockSeenRef = useRef<number | null>(pane.last_block?.id ?? null);
  const outcomeTimerRef = useRef<number | null>(null);
  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState("");
  const [findCase, setFindCase] = useState(false);
  const [findWord, setFindWord] = useState(false);
  const [findRegex, setFindRegex] = useState(false);
  const [findMatches, setFindMatches] = useState<FindMatch[]>([]);
  const [findIndex, setFindIndex] = useState(0);
  const [findInvalid, setFindInvalid] = useState(false);
  const [findTick, setFindTick] = useState(0);
  const findInputRef = useRef<HTMLInputElement>(null);
  const findOpenRef = useRef(false);
  findOpenRef.current = findOpen;
  const findStateRef = useRef({
    query: "",
    caseSensitive: false,
    wholeWord: false,
    regex: false,
    index: 0,
  });
  findStateRef.current = {
    query: findQuery,
    caseSensitive: findCase,
    wholeWord: findWord,
    regex: findRegex,
    index: findIndex,
  };

  useEffect(() => {
    const el = hostRef.current;
    if (!el) return;

    let disposed = false;
    let reconnectTimer: number | null = null;
    let findRefresh: number | null = null;
    let ws: WebSocket | null = null;

    const term = new Terminal({
      cursorBlink: isDaemon && defaults.cursor_blinking,
      cursorStyle: defaults.cursor_style,
      fontSize: window.innerWidth <= 768 ? Math.min(defaults.font_size, 11) : defaults.font_size,
      lineHeight: defaults.line_height,
      minimumContrastRatio: defaults.minimum_contrast,
      fontFamily: resolveMonoFont(),
      scrollback: defaults.scrollback,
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
        // 规避 @xterm/xterm 5.5 DomRenderer resize 时重绘已清理选区的残影
        if (!term.hasSelection()) term.clearSelection();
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
    const writeSub = term.onWriteParsed(() => {
      if (!findOpenRef.current || findRefresh !== null) return;
      findRefresh = window.setTimeout(() => {
        findRefresh = null;
        setFindTick((v) => (v + 1) % 1_000_000);
      }, 180);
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
              cursor_row?: number;
              cursor_col?: number;
              cursor_visible?: boolean;
              error?: string;
            };
            if (msg.type === "pane.ready") {
              isBinaryRef.current = msg.stream === "binary";
              sendResize();
            } else if (msg.type === "pane.screen" && typeof msg.text === "string") {
              applyBridgeScreen(
                term,
                {
                  text: msg.text,
                  cursor_row: msg.cursor_row,
                  cursor_col: msg.cursor_col,
                  cursor_visible: msg.cursor_visible,
                },
                () => disposed,
              );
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
      if (findRefresh !== null) window.clearTimeout(findRefresh);
      dataSub.dispose();
      writeSub.dispose();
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
    const term = termRef.current;
    if (!term) return;
    term.options.cursorBlink = isDaemon && defaults.cursor_blinking;
    term.options.cursorStyle = defaults.cursor_style;
    term.options.fontSize =
      window.innerWidth <= 768 ? Math.min(defaults.font_size, 11) : defaults.font_size;
    term.options.lineHeight = defaults.line_height;
    term.options.minimumContrastRatio = defaults.minimum_contrast;
    term.options.scrollback = defaults.scrollback;
    try {
      fitRef.current?.fit();
      if (!term.hasSelection()) term.clearSelection();
    } catch {
      // ignore fit race
    }
  }, [
    isDaemon,
    defaults.cursor_blinking,
    defaults.cursor_style,
    defaults.font_size,
    defaults.line_height,
    defaults.minimum_contrast,
    defaults.scrollback,
  ]);

  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    term.options.theme = buildXtermTheme(theme);
    // 规避 @xterm/xterm 5.5 DomRenderer 切换主题时重绘已清理选区的残影
    if (!term.hasSelection()) term.clearSelection();
  }, [theme]);

  useEffect(() => {
    setBlocks([]);
    lastBlockSeenRef.current = pane.last_block?.id ?? null;
    setOutcome(null);
    if (outcomeTimerRef.current !== null) {
      window.clearTimeout(outcomeTimerRef.current);
      outcomeTimerRef.current = null;
    }
  }, [pane.pane]);

  // 命令块从运行中转为结束（或新完成一条）时，短暂显示退出结果胶囊。
  useEffect(() => {
    const block = pane.last_block;
    if (!block) {
      lastBlockSeenRef.current = null;
      setOutcome(null);
      return;
    }
    if (lastBlockSeenRef.current === null) {
      lastBlockSeenRef.current = block.id;
      return;
    }
    if (lastBlockSeenRef.current === block.id) return;
    lastBlockSeenRef.current = block.id;
    if (block.exit === 0 && (block.duration_ms ?? 0) < 1000) {
      setOutcome(null);
      return;
    }
    setOutcome(block);
    if (outcomeTimerRef.current !== null) window.clearTimeout(outcomeTimerRef.current);
    outcomeTimerRef.current = window.setTimeout(() => setOutcome(null), 4200);
  }, [pane.last_block]);

  useEffect(() => {
    if (pane.running_block) setOutcome(null);
  }, [pane.running_block?.id]);

  useEffect(() => {
    return () => {
      if (outcomeTimerRef.current !== null) window.clearTimeout(outcomeTimerRef.current);
    };
  }, []);

  // 查找条：查询或选项变化时重新扫描，并定位到最近一条匹配。
  useEffect(() => {
    const term = termRef.current;
    if (!term || !findOpen) return;
    if (!findQuery) {
      setFindMatches([]);
      setFindInvalid(false);
      setFindIndex(0);
      term.clearSelection();
      return;
    }
    const { matches, invalid } = findBufferMatches(term, findQuery, findCase, findWord, findRegex);
    setFindMatches(matches);
    setFindInvalid(invalid);
    if (matches.length === 0) {
      setFindIndex(0);
      term.clearSelection();
      return;
    }
    const idx = matches.length - 1;
    setFindIndex(idx);
    const m = matches[idx];
    term.scrollToLine(m.row);
    term.select(m.col, m.row, m.len);
  }, [findOpen, findQuery, findCase, findWord, findRegex, pane.pane]);

  // 查找条打开期间输出更新：重新扫描并保留当前匹配序号，不强行滚动视口。
  useEffect(() => {
    if (!findOpen) return;
    const term = termRef.current;
    if (!term) return;
    const state = findStateRef.current;
    if (!state.query) return;
    const { matches, invalid } = findBufferMatches(
      term,
      state.query,
      state.caseSensitive,
      state.wholeWord,
      state.regex,
    );
    setFindMatches(matches);
    setFindInvalid(invalid);
    if (matches.length === 0) {
      setFindIndex(0);
      term.clearSelection();
      return;
    }
    const idx = Math.min(state.index, matches.length - 1);
    setFindIndex(idx);
    const m = matches[idx];
    term.select(m.col, m.row, m.len);
  }, [findTick]);

  // 关闭查找时清理高亮选区。
  useEffect(() => {
    if (findOpen) return;
    termRef.current?.clearSelection();
  }, [findOpen]);

  useEffect(() => {
    if (!blocksOpen || !isDaemon) return;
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
  }, [blocksOpen, isDaemon, pane.pane]);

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

  const openFind = () => {
    setFindOpen(true);
    requestAnimationFrame(() => {
      findInputRef.current?.focus();
      findInputRef.current?.select();
    });
  };

  const closeFind = () => {
    setFindOpen(false);
    setFindQuery("");
    setFindMatches([]);
    setFindIndex(0);
    setFindInvalid(false);
    termRef.current?.clearSelection();
    termRef.current?.focus();
  };

  const stepFind = (delta: number) => {
    const term = termRef.current;
    if (!term || findMatches.length === 0) return;
    const next = (findIndex + delta + findMatches.length) % findMatches.length;
    setFindIndex(next);
    const m = findMatches[next];
    term.scrollToLine(m.row);
    term.select(m.col, m.row, m.len);
  };

  const handleFindKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      closeFind();
    } else if (e.key === "Enter" || e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const back = e.key === "ArrowUp" || (e.key === "Enter" && e.shiftKey);
      stepFind(back ? -1 : 1);
    }
  };

  const handleShellKeyDown = (e: KeyboardEvent) => {
    if ((e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === "f") {
      e.preventDefault();
      e.stopPropagation();
      openFind();
    } else if (findOpen && e.key === "Escape") {
      e.preventDefault();
      closeFind();
    }
  };

  const progress = pane.status?.progress;
  const showProgress = typeof progress === "number" && progress >= 0 && progress <= 100;
  const canApprove =
    pane.status?.state === "blocked" &&
    !pane.locked &&
    !pane.ended &&
    (!pane.status.kind || pane.status.kind === "permission");
  const runningBlock =
    !pane.ended && pane.running_block?.cmd ? pane.running_block : undefined;
  const visibleOutcome = outcome?.cmd ? outcome : null;
  const stickyBlock = runningBlock ?? visibleOutcome;
  const stickyKind = runningBlock
    ? "running"
    : visibleOutcome
      ? visibleOutcome.exit === 0
        ? "ok"
        : "fail"
      : "";
  const outcomeDuration =
    visibleOutcome && visibleOutcome.duration_ms !== undefined && visibleOutcome.duration_ms >= 50
      ? visibleOutcome.duration_ms < 1000
        ? `${visibleOutcome.duration_ms}ms`
        : `${(visibleOutcome.duration_ms / 1000).toFixed(1)}s`
      : null;
  const endedText = pane.ended
    ? pane.exit_code !== undefined
      ? `进程已退出（退出码 ${pane.exit_code}）`
      : "进程已退出"
    : null;

  return (
    <div
      class={`term-pane-shell ${findOpen ? "find-open" : ""}`}
      onMouseDown={onFocus}
      onKeyDown={handleShellKeyDown}
      title={pane.cwd || undefined}
    >
      <div class="term-stage">
        <div class="term-host" ref={hostRef} />

        {isDaemon && stickyBlock && (
          <div
            class={`pane-sticky-cmd ${stickyKind}`}
            title={stickyBlock.cmd}
            onClick={() => termRef.current?.scrollToBottom()}
          >
            <span class="sticky-band" />
            <span class="sticky-prompt">$</span>
            <span class="sticky-text">{stickyBlock.cmd}</span>
            {visibleOutcome && !runningBlock && (
              <span class="sticky-outcome">
                {visibleOutcome.exit === 0 ? <CheckIcon size={11} /> : <CloseIcon size={11} />}
                {visibleOutcome.exit !== 0 && (
                  <span class="sticky-exit">{visibleOutcome.exit}</span>
                )}
                {outcomeDuration && <span class="sticky-duration">{outcomeDuration}</span>}
              </span>
            )}
          </div>
        )}

        {showProgress && (
          <div class="pane-progress">
            <div class="pane-progress-fill" style={{ width: `${progress}%` }} />
          </div>
        )}

        {endedText && (
          <div class="pane-ended" role="status">
            <span class="pane-ended-text">{endedText}</span>
            <button
              type="button"
              class="btn btn-restart"
              title={isDaemon ? "沿用当前目录重新启动窗格" : "Bridge 模式请在桌面端重新启动"}
              disabled={!isDaemon}
              onClick={onRestart}
            >
              重新启动
            </button>
          </div>
        )}

        <div class="pane-float-toolbar" role="toolbar" aria-label="窗格操作">
          <button
            type="button"
            class={`toolbar-btn ${findOpen ? "active" : ""}`}
            title="查找 (⌘F / Ctrl+F)"
            onClick={openFind}
          >
            <SearchIcon size={13} />
          </button>
          {isDaemon && (
            <button
              type="button"
              class={`toolbar-btn ${blocksOpen ? "active" : ""}`}
              title="命令块（OSC 133）"
              onClick={() => setBlocksOpen((v) => !v)}
            >
              <ListIcon size={13} />
            </button>
          )}
          <button type="button" class="toolbar-btn" title="向右分屏" onClick={onSplitRight}>
            <SplitRightIcon size={13} />
          </button>
          <button type="button" class="toolbar-btn" title="向下分屏" onClick={onSplitDown}>
            <SplitDownIcon size={13} />
          </button>
          {canZoom && (
            <button
              type="button"
              class={`toolbar-btn ${zoomed ? "active" : ""}`}
              title={zoomed ? "还原分屏" : "放大窗格"}
              onClick={onZoom}
            >
              {zoomed ? <ShrinkIcon size={13} /> : <ExpandIcon size={13} />}
            </button>
          )}
          <button
            type="button"
            class={`toolbar-btn lock-btn ${pane.locked ? "active" : ""}`}
            title={
              isDaemon
                ? pane.locked
                  ? "解锁写入"
                  : "锁定写入"
                : "Bridge 模式请在桌面端切换写入锁"
            }
            disabled={!isDaemon}
            onClick={onToggleLock}
          >
            {pane.locked ? <LockIcon size={13} /> : <UnlockIcon size={13} />}
          </button>
          {canClose && (
            <button type="button" class="toolbar-btn danger" title="关闭窗格" onClick={onClose}>
              <CloseIcon size={13} />
            </button>
          )}
        </div>

        {findOpen && (
          <div class="find-bar" onMouseDown={(e) => e.stopPropagation()}>
            <SearchIcon size={12} className="find-icon" />
            <input
              ref={findInputRef}
              class="find-input"
              type="text"
              placeholder="在终端中查找…"
              value={findQuery}
              onInput={(e) => setFindQuery((e.currentTarget as HTMLInputElement).value)}
              onKeyDown={handleFindKeyDown}
            />
            <span class={`find-count ${findInvalid ? "invalid" : ""}`}>
              {findInvalid
                ? "无效"
                : findMatches.length > 0
                  ? `${findIndex + 1}/${findMatches.length}`
                  : "0"}
            </span>
            <button
              type="button"
              class={`find-toggle ${findCase ? "active" : ""}`}
              title="区分大小写"
              onClick={() => setFindCase((v) => !v)}
            >
              Aa
            </button>
            <button
              type="button"
              class={`find-toggle ${findWord ? "active" : ""}`}
              title="全词匹配"
              onClick={() => setFindWord((v) => !v)}
            >
              ab
            </button>
            <button
              type="button"
              class={`find-toggle ${findRegex ? "active" : ""}`}
              title="正则表达式"
              onClick={() => setFindRegex((v) => !v)}
            >
              .*
            </button>
            <button
              type="button"
              class="find-btn"
              title="上一个 (Shift+Enter)"
              disabled={findMatches.length === 0}
              onClick={() => stepFind(-1)}
            >
              <ChevronUpIcon size={12} />
            </button>
            <button
              type="button"
              class="find-btn"
              title="下一个 (Enter)"
              disabled={findMatches.length === 0}
              onClick={() => stepFind(1)}
            >
              <ChevronDownIcon size={12} />
            </button>
            <button type="button" class="find-btn" title="关闭 (Esc)" onClick={closeFind}>
              <CloseIcon size={12} />
            </button>
          </div>
        )}

        {blocksOpen && isDaemon && (
          <div class="blocks-panel">
            <div class="blocks-header">
              <span>OSC 133 命令块（最近 {blocks.length} 条）</span>
              <button type="button" class="toolbar-btn" title="关闭" onClick={() => setBlocksOpen(false)}>
                <CloseIcon size={11} />
              </button>
            </div>
            {blocks.length === 0 ? (
              <div class="blocks-empty">暂无已捕获的 OSC 133 命令块</div>
            ) : (
              <div class="blocks-list">
                {blocks.map((b) => (
                  <div key={b.id} class="block-item">
                    <span
                      class={`block-exit ${b.running ? "running" : b.exit === 0 ? "ok" : "fail"}`}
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
      </div>

      {focused && (
        <div class="quick-bar">
          <div class="quick-keys">
            {canApprove && (
              <button
                type="button"
                class="key-chip warn"
                onClick={() => onApprove(pane.pane, "y")}
                disabled={pane.locked || pane.ended}
              >
                <CheckIcon size={12} /> 批准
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
