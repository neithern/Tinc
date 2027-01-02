import { useEffect, useMemo, useRef, useState } from "preact/hooks";

export interface PaletteItem {
  id: string;
  group: string;
  title: string;
  subtitle?: string;
  shortcut?: string;
  run: () => void;
}

interface Props {
  open: boolean;
  items: PaletteItem[];
  onClose: () => void;
}

export function CommandPalette({ open, items, onClose }: Props) {
  const [query, setQuery] = useState("");
  const [index, setIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (open) {
      setQuery("");
      setIndex(0);
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  }, [open]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (it) =>
        it.title.toLowerCase().includes(q) ||
        it.group.toLowerCase().includes(q) ||
        (it.subtitle ?? "").toLowerCase().includes(q),
    );
  }, [items, query]);

  useEffect(() => {
    setIndex(0);
  }, [query]);

  if (!open) return null;

  const handleKeyDown = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      onClose();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setIndex((i) => (filtered.length === 0 ? 0 : (i + 1) % filtered.length));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setIndex((i) => (filtered.length === 0 ? 0 : (i - 1 + filtered.length) % filtered.length));
    } else if (e.key === "Enter") {
      e.preventDefault();
      const target = filtered[index];
      if (target) {
        onClose();
        target.run();
      }
    }
  };

  return (
    <div class="palette-backdrop" onClick={onClose}>
      <div class="palette-card" onClick={(e) => e.stopPropagation()}>
        <input
          ref={inputRef}
          class="palette-input"
          type="text"
          placeholder="命令面板：搜索窗格、启动 Agent、切换 8 套主题或执行操作…"
          value={query}
          onInput={(e) => setQuery((e.currentTarget as HTMLInputElement).value)}
          onKeyDown={handleKeyDown}
        />
        <div class="palette-list">
          {filtered.length === 0 ? (
            <div class="palette-empty">无匹配命令</div>
          ) : (
            filtered.map((item, i) => (
              <button
                key={item.id}
                type="button"
                class={`palette-row ${i === index ? "active" : ""}`}
                onMouseEnter={() => setIndex(i)}
                onClick={() => {
                  onClose();
                  item.run();
                }}
              >
                <span class="palette-group">{item.group}</span>
                <span class="palette-title">{item.title}</span>
                {item.subtitle && <span class="palette-sub">{item.subtitle}</span>}
                {item.shortcut && <span class="palette-kbd">{item.shortcut}</span>}
              </button>
            ))
          )}
        </div>
      </div>
    </div>
  );
}
