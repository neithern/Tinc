import type { ThemeSpec, ThemesCatalog } from "./types";

/** 与桌面端 `tinc_support::theme_tokens::env_badge_slot` 相同的 ASCII 小写 FNV-1a 哈希。 */
export function envBadgeSlot(envName: string, slotCount = 9): number {
  const lower = envName.toLowerCase();
  let hash = 0x811c9dc5;
  for (let i = 0; i < lower.length; i++) {
    hash ^= lower.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash % slotCount;
}

export function hexToRgba(hex: string, alpha: number): string {
  const clean = hex.replace("#", "");
  if (clean.length !== 6) return `rgba(128,128,128,${alpha})`;
  const r = parseInt(clean.slice(0, 2), 16);
  const g = parseInt(clean.slice(2, 4), 16);
  const b = parseInt(clean.slice(4, 6), 16);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

function parseHex(hex: string): [number, number, number] {
  const clean = hex.replace("#", "");
  if (clean.length !== 6) return [128, 128, 128];
  return [
    parseInt(clean.slice(0, 2), 16),
    parseInt(clean.slice(2, 4), 16),
    parseInt(clean.slice(4, 6), 16),
  ];
}

/** 与 `winc_theme::Palette::build` 的 `mix(fg, bg, t)` 一致：`bg + (fg - bg) * t`。 */
export function mixColor(fg: string, bg: string, t: number): string {
  const [fr, fg2, fb] = parseHex(fg);
  const [br, bg2, bb] = parseHex(bg);
  const mix = (a: number, b: number) => Math.round(b + (a - b) * t);
  return `rgb(${mix(fr, br)}, ${mix(fg2, bg2)}, ${mix(fb, bb)})`;
}

/** 计算外部会话或 Root 提权环境对应的主题语义色（Root 固定使用 error 危险色）。 */
export function envAccentColor(
  env: string | undefined,
  theme: ThemeSpec | null,
  catalog: ThemesCatalog | null,
): string | null {
  if (!env) return null;
  if (env === "Root") {
    return theme?.error ?? "#f07f7f";
  }
  const dark = theme?.dark ?? true;
  const badges = dark ? catalog?.badges_dark : catalog?.badges_light;
  if (!badges || badges.length === 0) return null;
  return badges[envBadgeSlot(env, badges.length)] ?? null;
}

/** 将桌面同源主题色板注入到根节点 CSS 变量。 */
export function applyThemeCssVars(theme: ThemeSpec): void {
  const root = document.documentElement;
  const dark = theme.dark;
  const ink = dark ? "#ffffff" : "#000000";
  root.setAttribute("data-theme", dark ? "dark" : "light");
  root.style.setProperty("--bg", theme.frame);
  root.style.setProperty("--surface", theme.card);
  root.style.setProperty("--popup", theme.popup);
  root.style.setProperty("--surface-hover", theme.dark ? "rgba(255,255,255,0.07)" : "rgba(0,0,0,0.05)");
  root.style.setProperty("--surface-active", hexToRgba(theme.accent, theme.dark ? 0.18 : 0.12));
  root.style.setProperty("--border", theme.dark ? "rgba(255,255,255,0.10)" : "rgba(15,23,42,0.11)");
  root.style.setProperty("--border-strong", theme.dark ? "rgba(255,255,255,0.18)" : "rgba(15,23,42,0.20)");
  root.style.setProperty("--text", theme.text);
  root.style.setProperty("--muted", theme.text_muted);
  root.style.setProperty("--dim", theme.text_dim);
  root.style.setProperty("--accent", theme.accent);
  root.style.setProperty("--accent-fill", theme.accent_fill);
  root.style.setProperty("--accent-bg", hexToRgba(theme.accent, theme.dark ? 0.18 : 0.12));
  root.style.setProperty("--warning", theme.warning);
  root.style.setProperty("--warning-bg", hexToRgba(theme.warning, theme.dark ? 0.20 : 0.16));
  root.style.setProperty("--done", theme.done);
  root.style.setProperty("--error", theme.error);
  root.style.setProperty("--term-bg", theme.card);
  root.style.setProperty("--term-fg", theme.text);
  root.style.setProperty("--term-cursor", theme.accent);
  root.style.setProperty("--term-sel", theme.selection);

  // 与桌面 `winc_theme::Palette::build` 同源派生层次色（8 套精选主题均为 tinted 主题）。
  root.style.setProperty("--hover", hexToRgba(theme.text, dark ? 0.05 : 0.045));
  root.style.setProperty("--current-file", hexToRgba(theme.text, dark ? 0.08 : 0.07));
  root.style.setProperty("--separator", hexToRgba(theme.text, dark ? 0.06 : 0.07));
  root.style.setProperty("--selected", mixColor(theme.accent_fill, theme.card, dark ? 0.32 : 0.16));
  root.style.setProperty(
    "--selected-inactive",
    mixColor(ink, theme.card, dark ? 0.12 : 0.07),
  );
  root.style.setProperty(
    "--tab-track",
    mixColor(theme.text, theme.frame, dark ? 0.05 : 0.045),
  );
  root.style.setProperty(
    "--tab-fill",
    mixColor(theme.accent_fill, theme.card, dark ? 0.24 : 0.1),
  );
  root.style.setProperty(
    "--tab-edge",
    mixColor(theme.accent_fill, theme.card, dark ? 0.6 : 0.45),
  );
  root.style.setProperty("--shadow-color", dark ? "rgba(0,0,0,0.42)" : "rgba(15,23,42,0.18)");
  const metaThemeColor = document.querySelector('meta[name="theme-color"]');
  if (metaThemeColor) {
    metaThemeColor.setAttribute("content", theme.frame);
  }
}
