import type { ThemeSpec, ThemesCatalog } from "./types";

/** 与桌面端 `tinc_support::theme_tokens::env_badge_slot` 相同的 FNV-1a 哈希。 */
export function envBadgeSlot(envName: string, slotCount = 9): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < envName.length; i++) {
    hash ^= envName.charCodeAt(i);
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
  root.setAttribute("data-theme", theme.dark ? "dark" : "light");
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
  root.style.setProperty("--term-sel", hexToRgba(theme.selection, 0.72));
}
