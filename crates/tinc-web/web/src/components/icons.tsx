import type { ComponentChildren } from "preact";

import agyIcon from "../../../../tinc-app/assets/agents/agy.svg?raw";
import claudeIcon from "../../../../tinc-app/assets/agents/claude.svg?raw";
import codexIcon from "../../../../tinc-app/assets/agents/codex.svg?raw";
import copilotIcon from "../../../../tinc-app/assets/agents/copilot.svg?raw";
import grokIcon from "../../../../tinc-app/assets/agents/grok.svg?raw";
import kimiIcon from "../../../../tinc-app/assets/agents/kimi.svg?raw";
import opencodeIcon from "../../../../tinc-app/assets/agents/opencode.svg?raw";
import piIcon from "../../../../tinc-app/assets/agents/pi.svg?raw";
import qoderIcon from "../../../../tinc-app/assets/agents/qoder.svg?raw";

const AGENT_ICONS: Record<string, string> = {
  "Claude Code": claudeIcon,
  "Codex CLI": codexIcon,
  Antigravity: agyIcon,
  OpenCode: opencodeIcon,
  "Copilot CLI": copilotIcon,
  Qoder: qoderIcon,
  Pi: piIcon,
  "Grok Build": grokIcon,
  Kimi: kimiIcon,
};

function agentIconSvg(agent: string | undefined): string | null {
  if (!agent) return null;
  const exact = AGENT_ICONS[agent];
  if (exact) return exact;
  const lower = agent.toLowerCase();
  if (lower.includes("claude")) return claudeIcon;
  if (lower.includes("codex")) return codexIcon;
  if (lower.includes("gemini") || lower.includes("agy") || lower.includes("antigravity")) {
    return agyIcon;
  }
  if (lower.includes("opencode")) return opencodeIcon;
  if (lower.includes("copilot")) return copilotIcon;
  if (lower.includes("qoder")) return qoderIcon;
  if (lower.includes("grok") || lower.includes("cursor")) return grokIcon;
  if (lower.includes("kimi")) return kimiIcon;
  if (lower === "pi" || lower.includes(" pi") || lower.startsWith("pi ")) return piIcon;
  return null;
}

interface IconProps {
  size?: number;
  className?: string;
}

/** 桌面标签栏同款 `>_` 终端标识（非 Agent 窗格使用）。 */
export function TincGlyph({ className }: IconProps) {
  return (
    <svg
      class={`tinc-glyph ${className ?? ""}`}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="2.2"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      <polyline points="5.5,7 11.5,12 5.5,17" />
      <line x1="13.5" y1="17" x2="19.5" y2="17" />
    </svg>
  );
}

/** 内置 Agent 原色图标（与桌面 `tinc-app/assets/agents/*.svg` 同源），未知 Agent 回退 Tinc `>_` 标识。 */
export function AgentIcon({
  agent,
  className,
}: {
  agent?: string;
  className?: string;
}) {
  const svg = agentIconSvg(agent);
  if (!svg) return <TincGlyph className={className} />;
  return (
    <span
      class={`agent-icon ${className ?? ""}`}
      aria-hidden="true"
      dangerouslySetInnerHTML={{ __html: svg }}
    />
  );
}

function SvgIcon({
  size = 14,
  className,
  children,
}: IconProps & { children: ComponentChildren }) {
  return (
    <svg
      class={`ui-icon ${className ?? ""}`}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      stroke-width="1.8"
      stroke-linecap="round"
      stroke-linejoin="round"
      aria-hidden="true"
    >
      {children}
    </svg>
  );
}

export function PanelLeftIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <rect x="3" y="4" width="18" height="16" rx="3" />
      <line x1="9" y1="4" x2="9" y2="20" />
    </SvgIcon>
  );
}

export function PlusIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <line x1="12" y1="5" x2="12" y2="19" />
      <line x1="5" y1="12" x2="19" y2="12" />
    </SvgIcon>
  );
}

export function SparkleIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <path d="M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8L12 3z" />
      <path d="M18.5 15.5l.9 2.1 2.1.9-2.1.9-.9 2.1-.9-2.1-2.1-.9 2.1-.9.9-2.1z" />
    </SvgIcon>
  );
}

export function ThemeIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M12 3.5a8.5 8.5 0 0 0 0 17z" fill="currentColor" stroke="none" />
    </SvgIcon>
  );
}

export function LogoutIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <path d="M10 5H6a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h4" />
      <line x1="10" y1="12" x2="20" y2="12" />
      <polyline points="16,8 20,12 16,16" />
    </SvgIcon>
  );
}

export function SearchIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <circle cx="11" cy="11" r="6.5" />
      <line x1="15.8" y1="15.8" x2="20" y2="20" />
    </SvgIcon>
  );
}

export function CloseIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <line x1="6" y1="6" x2="18" y2="18" />
      <line x1="18" y1="6" x2="6" y2="18" />
    </SvgIcon>
  );
}

export function CheckIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <polyline points="5,12.5 10,17.5 19,7" />
    </SvgIcon>
  );
}

export function LockIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <rect x="5" y="11" width="14" height="9" rx="2.5" />
      <path d="M8 11V8a4 4 0 0 1 8 0v3" />
    </SvgIcon>
  );
}

export function UnlockIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <rect x="5" y="11" width="14" height="9" rx="2.5" />
      <path d="M8 11V8a4 4 0 0 1 7.5-1.8" />
    </SvgIcon>
  );
}

export function SplitRightIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <rect x="3" y="5" width="18" height="14" rx="2.5" />
      <line x1="12" y1="5" x2="12" y2="19" />
    </SvgIcon>
  );
}

export function SplitDownIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <rect x="3" y="5" width="18" height="14" rx="2.5" />
      <line x1="3" y1="12" x2="21" y2="12" />
    </SvgIcon>
  );
}

export function ExpandIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <polyline points="9,4 4,4 4,9" />
      <polyline points="15,4 20,4 20,9" />
      <polyline points="9,20 4,20 4,15" />
      <polyline points="15,20 20,20 20,15" />
    </SvgIcon>
  );
}

export function ShrinkIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <polyline points="4,9 9,9 9,4" />
      <polyline points="20,9 15,9 15,4" />
      <polyline points="4,15 9,15 9,20" />
      <polyline points="20,15 15,15 15,20" />
    </SvgIcon>
  );
}

export function ListIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <line x1="9" y1="7" x2="20" y2="7" />
      <line x1="9" y1="12" x2="20" y2="12" />
      <line x1="9" y1="17" x2="20" y2="17" />
      <circle cx="5" cy="7" r="1" fill="currentColor" stroke="none" />
      <circle cx="5" cy="12" r="1" fill="currentColor" stroke="none" />
      <circle cx="5" cy="17" r="1" fill="currentColor" stroke="none" />
    </SvgIcon>
  );
}

export function GridIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <rect x="4" y="4" width="6.5" height="6.5" rx="1.6" />
      <rect x="13.5" y="4" width="6.5" height="6.5" rx="1.6" />
      <rect x="4" y="13.5" width="6.5" height="6.5" rx="1.6" />
      <rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1.6" />
    </SvgIcon>
  );
}

export function ChevronUpIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <polyline points="6,15 12,9 18,15" />
    </SvgIcon>
  );
}

export function ChevronDownIcon(props: IconProps) {
  return (
    <SvgIcon {...props}>
      <polyline points="6,9 12,15 18,9" />
    </SvgIcon>
  );
}
